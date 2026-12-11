<script lang="ts">
  // Диалог «Новый SSH Host»: алиас, адрес, пользователь, порт и ключ. Новый ключ
  // создаёт системный ssh-keygen, запись добавляется в SSH config только после
  // подтверждения, подключение проверяется по сохранённому алиасу.
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import Dialog from './design/Dialog.svelte';
  import { Button } from '$lib/components/ui/button';
  import { failure, t } from './i18n/index.svelte';
  import { messages } from './i18n/messages';
  import { confirmationRequest, endpointLabel, type HostReport } from './ssh-tofu';
  import { defaultKeyName, draftErrors, draftValid, emptyDraft, toEntry, type HostDraft } from './new-host';

  let { onClose, onSaved }: { onClose: () => void; onSaved: (alias: string) => void } = $props();

  let draft = $state<HostDraft>(emptyDraft());
  let keys = $state<{ path: string; has_public: boolean }[]>([]);
  let user = $state('');
  let busy = $state(false);
  let message = $state('');
  let error = $state('');
  let keyGeneration = 0;
  let validatedKey = $state<{ scope: string; text: string }>();
  const keyScope = $derived(JSON.stringify([draft.keyMode, draft.keyMode === 'new' ? draft.newKeyName : draft.key]));
  const publicKey = $derived(validatedKey?.scope === keyScope ? validatedKey.text : '');
  let publicKeyField = $state<HTMLTextAreaElement>();
  let preview = $state('');
  let savedAlias = $state('');
  let saved = $state<{ path: string; backup: string | null } | null>(null);
  let report = $state<HostReport | null>(null);
  let confirming = $state<'save' | 'accept' | null>(null);
  let touched = $state(false);
  // Имя файла ключа следует за алиасом, пока пользователь не ввёл своё.
  let nameEdited = $state(false);

  const errors = $derived(touched ? draftErrors(draft) : {});
  const ready = $derived(draftValid(draft));
  const reportText = $derived.by(() => {
    if (!report) return '';
    const key = ('newhost.result.' + report.status) as keyof typeof messages;
    return key in messages ? t(key) : report.status;
  });

  // Публичный ключ выбранного существующего ключа показывается сразу.
  $effect(() => {
    const scope = keyScope;
    const generation = ++keyGeneration;
    validatedKey = undefined;
    if (draft.keyMode === 'existing' && draft.key) {
      void invoke<string>('ssh_public_key', { path: draft.key })
        .then(text => { if (generation === keyGeneration && scope === keyScope) validatedKey = { scope, text }; })
        .catch(() => { if (generation === keyGeneration && scope === keyScope) validatedKey = undefined; });
    }
    return () => { ++keyGeneration; };
  });

  // Атомарный живой предпросмотр записи: Rust собирает блок по тем же правилам, что и при сохранении.
  $effect(() => {
    const entry = toEntry(draft);
    if (!draftValid(draft)) {
      preview = '';
      return;
    }
    let active = true;
    const timer = window.setTimeout(() => {
      void invoke<string>('ssh_host_preview', { entry })
        .then(block => { if (active) preview = block; })
        .catch(() => { if (active) preview = ''; });
    }, 150);
    return () => { active = false; window.clearTimeout(timer); };
  });

  onMount(() => {
    void invoke<{ keys: { path: string; has_public: boolean }[]; user: string }>('ssh_keys')
      .then(result => {
        keys = result.keys;
        user = result.user;
        draft.key = result.keys[0]?.path ?? '';
      })
      .catch(e => { error = failure(e); });
  });

  async function run<T>(work: () => Promise<T>): Promise<T | undefined> {
    busy = true;
    error = '';
    message = '';
    try {
      return await work();
    } catch (e) {
      error = failure(e);
    } finally {
      busy = false;
    }
  }

  function suggestKeyName() {
    if (!nameEdited) draft.newKeyName = defaultKeyName(draft.alias);
  }

  async function copy() {
    if (!publicKey || busy) return;
    try {
      await navigator.clipboard.writeText(publicKey);
      message = t('app.copied');
    } catch {
      message = t('app.copyFailed');
      publicKeyField?.focus();
      publicKeyField?.select();
    }
  }

  async function save() {
    const result = await run(() => invoke<{ path: string; backup: string | null; block: string }>('ssh_host_save', { entry: toEntry(draft) }));
    confirming = null;
    if (!result) return;
    saved = result;
    savedAlias = draft.alias.trim();
    message = result.backup
      ? t('newhost.saved', { path: result.path, backup: result.backup })
      : t('newhost.savedNoBackup', { path: result.path });
    onSaved(savedAlias);
  }

  async function test() {
    const result = await run(() => invoke<HostReport>('ssh_host_test', { alias: savedAlias }));
    if (!result) return;
    report = result;
    // Неизвестный сервер: отпечатки показываются до того, как ключ попадёт в known_hosts.
    confirming = result.status === 'hostkey' && result.confirmation ? 'accept' : null;
  }

  async function accept() {
    const prompt = report?.confirmation;
    confirming = null;
    if (!prompt) return;
    report = null;
    const path = await run(() => invoke<string>('ssh_host_accept', confirmationRequest(prompt)));
    if (!path) return;
    message = t('newhost.accepted');
    await test();
  }
</script>

<Dialog title={t('newhost.title')} {onClose} wide {busy}>
  <p>{t('newhost.hint')}</p>

  <div class="grid">
    <label class:invalid={errors.alias}>{t('newhost.alias')}
      <input disabled={busy || !!savedAlias} bind:value={draft.alias} placeholder={t('newhost.aliasPlaceholder')}
        autocomplete="off" spellcheck="false" oninput={() => suggestKeyName()} />
    </label>
    <label class:invalid={errors.hostname}>{t('newhost.hostname')}
      <input disabled={busy} bind:value={draft.hostname} placeholder={t('newhost.hostnamePlaceholder')}
        autocomplete="off" spellcheck="false" />
    </label>
    <label class:invalid={errors.user}>{t('newhost.user')}
      <input disabled={busy} bind:value={draft.user} placeholder={t('newhost.userPlaceholder', { user })}
        autocomplete="off" spellcheck="false" />
    </label>
    <label class:invalid={errors.port}>{t('newhost.port')}
      <input disabled={busy} type="number" min="1" max="65535" bind:value={draft.port} />
    </label>
  </div>

  <fieldset disabled={busy} class="keys">
    <legend>{t('newhost.key')}</legend>
    <label class="choice"><input type="radio" value="agent" bind:group={draft.keyMode} /> {t('newhost.keyAgent')}</label>
    <label class="choice" class:invalid={errors.key}>
      <input type="radio" value="existing" bind:group={draft.keyMode} disabled={!keys.length} /> {t('newhost.keyExisting')}
      {#if draft.keyMode === 'existing'}
        <select bind:value={draft.key} aria-label={t('newhost.keyExisting')}>
          {#each keys as key (key.path)}<option value={key.path}>{key.path}{key.has_public ? t('settings.withPub') : ''}</option>{/each}
        </select>
      {/if}
    </label>
    <label class="choice"><input type="radio" value="new" bind:group={draft.keyMode} /> {t('newhost.keyNew')}</label>
    <!-- Пароль вводит сам пользователь в терминале: в диалоге поля для него нет. -->
    <label class="choice"><input type="radio" value="password" bind:group={draft.keyMode} /> {t('newhost.keyPassword')}</label>
    {#if draft.keyMode === 'password'}
      <p class="password">{t('newhost.passwordHint')}</p>
    {/if}

    {#if draft.keyMode === 'new'}
      <div class="grid nested">
        <label class:invalid={errors.newKeyName}>{t('newhost.keyFile')}
          <input bind:value={draft.newKeyName} autocomplete="off" spellcheck="false" oninput={() => { nameEdited = true; }} />
        </label>
        <label>{t('newhost.keyComment')}
          <input bind:value={draft.comment} autocomplete="off" placeholder={`${draft.alias || 'host'}@fernruf`} />
        </label>
        <label class="wide">{t('newhost.passphrase')}
          <input type="password" bind:value={draft.passphrase} autocomplete="new-password" />
        </label>
        <label class="wide check"><input type="checkbox" bind:checked={draft.addToAgent} /> {t('newhost.addToAgent')}</label>
      </div>
      <p>{t('newhost.passphraseHint')}</p>
      <Button type="button" class="fr-btn fr-btn-controls fr-btn-dialog fr-btn-primary" disabled={!draft.newKeyName} onclick={() => void run(async () => {
        const generation = ++keyGeneration;
        const scope = keyScope;
        validatedKey = undefined;
        const made = await invoke<{ path: string; public_key: string; agent: boolean }>('ssh_key_generate', {
          request: { name: draft.newKeyName.trim(), comment: draft.comment.trim(), passphrase: draft.passphrase, add_to_agent: draft.addToAgent }
        });
        if (scope !== keyScope || generation !== keyGeneration) return;
        validatedKey = { scope, text: made.public_key };
        draft.passphrase = '';
        message = t('newhost.generated', { path: made.path }) + (made.agent ? t('newhost.generatedAgent') : '');
      })}>{t('newhost.generate')}</Button>
    {/if}
  </fieldset>

  {#if publicKey}
    <div class="public">
      <label>{t('newhost.publicKey')}
        <textarea bind:this={publicKeyField} readonly rows="2" value={publicKey}></textarea>
      </label>
      <div class="row">
        <Button type="button" class="fr-btn fr-btn-controls fr-btn-dialog" disabled={busy} onclick={() => void copy()}>{t('newhost.copyPublic')}</Button>
      </div>
      <p>{t('newhost.publicHint')}</p>
    </div>
  {/if}

  <h4>{t('newhost.preview')}</h4>
  <pre class="preview" class:empty={!preview}>{preview || '—'}</pre>
  <p>{t('newhost.previewHint')}</p>

  {#if savedAlias}
    <div class="test">
      <Button type="button" class="fr-btn fr-btn-controls fr-btn-dialog" disabled={busy} onclick={() => void test()}>{t('newhost.test')}</Button>
      <span class:ok={report?.status === 'ok'} class:bad={!!report && report.status !== 'ok'} role="status">
        {report ? reportText + (report.detail ? ` (${report.detail})` : '') : t('newhost.testHint')}
      </span>
    </div>
  {/if}
  {#if message}<p class="ok" role="status">{message}</p>{/if}
  {#if error}<p class="bad" role="alert">{error}</p>{/if}

  {#snippet footer()}
    <Button type="button" class="fr-btn fr-btn-controls fr-btn-dialog" onclick={onClose}>{t('app.close')}</Button>
    <Button type="button" class="fr-btn fr-btn-controls fr-btn-dialog fr-btn-primary" disabled={busy || !ready || !!savedAlias} onclick={() => { touched = true; if (ready) confirming = 'save'; }}>
      {t('newhost.save')}
    </Button>
  {/snippet}
</Dialog>

{#if confirming === 'save'}
  <Dialog title={t('newhost.save')} label={t('newhost.save')} busy={busy} onClose={() => { confirming = null; }}>
    <p class="strong">{t('newhost.saveConfirm', { alias: draft.alias })}</p>
    <pre class="preview">{preview}</pre>
    {#snippet footer()}
      <Button type="button" class="fr-btn fr-btn-controls fr-btn-dialog" onclick={() => { confirming = null; }}>{t('app.cancel')}</Button>
      <Button type="button" class="fr-btn fr-btn-controls fr-btn-dialog fr-btn-primary" disabled={busy} onclick={() => void save()}>{t('newhost.save')}</Button>
    {/snippet}
  </Dialog>
{:else if confirming === 'accept'}
  <Dialog title={t('newhost.acceptTitle')} label={t('newhost.acceptTitle')} busy={busy} onClose={() => { confirming = null; }}>
    <p>{t('newhost.acceptHint')}</p>
    {#if report?.confirmation}
      {@const prompt = report.confirmation}
      <p>{endpointLabel(prompt)}</p>
      <p class="fingerprints"><strong>{prompt.key.kind}</strong> <code>{prompt.key.fingerprint}</code></p>
    {/if}
    {#snippet footer()}
      <Button type="button" class="fr-btn fr-btn-controls fr-btn-dialog" onclick={() => { confirming = null; }}>{t('app.cancel')}</Button>
      <Button type="button" class="fr-btn fr-btn-controls fr-btn-dialog fr-btn-primary" disabled={busy} onclick={() => void accept()}>{t('newhost.accept')}</Button>
    {/snippet}
  </Dialog>
{/if}

<style>
  .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 210px), 1fr)); gap: 12px; margin-top: 12px; }
  label { display: flex; flex-direction: column; gap: 5px; color: var(--muted-foreground); font-size: 11px; }
  label.wide { grid-column: 1 / -1; }
  label.invalid input, label.invalid select { border-color: var(--error); }
  input:not([type="checkbox"]):not([type="radio"]), select, textarea {
    font: inherit; color: var(--text); background: var(--surface); border: 1px solid var(--line);
    border-radius: 10px; padding: 7px 10px; min-width: 0; box-sizing: border-box;
  }
  textarea { resize: vertical; font-family: ui-monospace, Menlo, monospace; font-size: 11px; }
  input:focus-visible, select:focus-visible { outline: 1px solid var(--ring); outline-offset: 1px; }
  .keys { margin: 16px 0 0; padding: 12px; border: 1px solid var(--line); border-radius: 14px; display: grid; gap: 8px; }
  .keys legend { padding: 0 6px; color: var(--muted-foreground); font-size: 11px; }
  .choice { flex-direction: row; align-items: center; gap: 8px; color: var(--text); font-size: 12px; flex-wrap: wrap; }
  .choice input { accent-color: var(--ring); }
  .nested { margin: 4px 0 4px 24px; }
  .password { margin: 0 0 0 24px; color: var(--muted-foreground); font-size: 11px; overflow-wrap: anywhere; }
  .check { flex-direction: row; align-items: center; gap: 8px; color: var(--text); font-size: 12px; }
  .public { margin-top: 14px; display: grid; gap: 8px; }
  .row { display: flex; flex-wrap: wrap; gap: 8px; }
  h4 { margin: 18px 0 6px; font-size: 11px; color: var(--muted-foreground); text-transform: uppercase; letter-spacing: .04em; }
  .preview {
    margin: 0; padding: 12px; background: var(--surface); border: 1px solid var(--line); border-radius: 12px;
    color: var(--text); font-family: ui-monospace, Menlo, monospace; font-size: 12px; line-height: 1.5;
    white-space: pre-wrap; overflow-wrap: anywhere;
  }
  .preview.empty { color: var(--muted-foreground); }
  .test { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; margin-top: 14px; }
  .ok { color: var(--ring); font-size: 12px; }
  .bad { color: var(--error); font-size: 12px; }
  .fingerprints { margin: 0; padding: 0 0 0 18px; color: var(--text); font-size: 12px; display: grid; gap: 6px; }
  .fingerprints code { overflow-wrap: anywhere; }
</style>
