<script lang="ts">
  // Карточка «Оформление» в настройках: язык интерфейса и цвет левой панели.
  // Обе настройки локальные: действуют сразу и не уходят в синхронизацию.
  import { locales, getLocale, setLocale, t, type Locale } from './i18n/index.svelte';
  import { normalizeHex, sidebarStyle } from './appearance';

  let { color, onChange }: {
    // Сохранённое значение: HEX или null для стандартного цвета темы.
    color: string | null;
    onChange: (next: string | null) => void;
  } = $props();

  let text = $state('');
  let invalid = $state(false);
  let hexField: HTMLInputElement;
  // `<input type="color">` понимает только #rrggbb.
  const pickerValue = (hex: string | null): string => hex ?? '#232323';

  function commit(value: string) {
    text = value;
    const hex = normalizeHex(value);
    invalid = !hex && value.trim() !== '';
    if (!invalid) onChange(hex);
  }

  // Поле и пипетка показывают сохранённое значение, в том числе сброшенное.
  // Пока пользователь печатает, поле не переписывается нормализованным HEX.
  $effect(() => {
    if (document.activeElement === hexField) return;
    text = color ?? '';
    invalid = false;
  });
</script>

<article class="card">
  <div class="head">
    <div>
      <h2>{t('appearance.title')}</h2>
      <small>{t('appearance.hint')}</small>
    </div>
  </div>

  <div class="grid">
    <label>{t('appearance.language')}
      <select value={getLocale()} onchange={event => setLocale(event.currentTarget.value as Locale)}>
        {#each locales as locale (locale.code)}<option value={locale.code}>{t(locale.key)}</option>{/each}
      </select>
    </label>
    <label class="wide">{t('appearance.sidebarColor')}
      <div class="color-row">
        <input type="color" aria-label={t('appearance.sidebarColor')} value={pickerValue(color)}
          oninput={event => commit(event.currentTarget.value)} />
        <input class="hex" autocomplete="off" spellcheck="false" placeholder="#2f4858" bind:this={hexField}
          aria-label={t('appearance.colorValue')} aria-invalid={invalid} bind:value={text}
          oninput={event => commit(event.currentTarget.value)} />
        <button type="button" disabled={!color && !text} onclick={() => commit('')}>{t('appearance.reset')}</button>
      </div>
      <small class:bad={invalid}>{invalid ? t('appearance.colorInvalid') : t('appearance.colorHelp')}</small>
    </label>
  </div>

  {#if color}
    <!-- Образец показывает контраст текста на выбранном цвете. -->
    <div class="sample" style={sidebarStyle(color)} aria-hidden="true">
      <span>{t('appearance.preview')}</span>
      <small>Ω {t('nav.search')}</small>
    </div>
  {/if}
</article>

<style>
  .card { padding: 20px; background: var(--panel); border: 1px solid var(--line); border-radius: 18px; }
  .head { display: flex; align-items: flex-start; justify-content: space-between; gap: 16px; margin-bottom: 16px; }
  h2 { font-size: 17px; margin: 0 0 5px; }
  small { color: var(--muted-foreground); font-size: 11px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 220px), 1fr)); gap: 12px; }
  label { display: flex; flex-direction: column; gap: 5px; color: var(--muted-foreground); font-size: 11px; }
  label.wide { grid-column: 1 / -1; }
  select, input.hex, button {
    font: inherit; color: var(--text); background: var(--surface); border: 1px solid var(--line);
    border-radius: 12px; padding: 7px 10px; min-width: 0;
  }
  select:focus-visible, input:focus-visible, button:focus-visible { outline: 1px solid var(--ring); outline-offset: 1px; }
  input.hex { width: 130px; font-family: ui-monospace, Menlo, monospace; }
  input.hex[aria-invalid="true"] { border-color: var(--error); }
  input[type="color"] {
    width: 40px; height: 32px; padding: 2px; box-sizing: border-box;
    border: 1px solid var(--line); border-radius: 10px; background: var(--surface); cursor: pointer;
  }
  .color-row { display: flex; align-items: center; gap: 8px; }
  .color-row button { cursor: pointer; font-size: 12px; }
  button:hover { filter: brightness(1.13); }
  button:disabled { opacity: .5; cursor: default; }
  .bad { color: var(--error); }
  .sample {
    margin-top: 16px; padding: 12px 14px; border: 1px solid var(--line); border-radius: 12px;
    background: var(--panel); color: var(--text); display: flex; flex-direction: column; gap: 6px;
  }
  .sample small { color: var(--muted-foreground); }
</style>
