<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { rate, trace, type Metric, type Series } from './history';

  let { host, revision, warning }: { host: string; revision: number; warning?: string } = $props();
  const periods = [[1, '1 час'], [24, '24 часа'], [168, '7 дней'], [720, '30 дней']] as const;
  const charts: { title: string; keys: Metric[] }[] = [
    { title: 'CPU', keys: ['cpu'] }, { title: 'RAM', keys: ['ram'] },
    { title: 'Disk', keys: ['disk'] }, { title: 'Network', keys: ['net_rx', 'net_tx'] }
  ];
  let hours = $state(1);
  let saved = $state<{host: string; hours: number; data: Series}>();
  let series = $derived(saved?.host === host && saved.hours === hours ? saved.data : undefined);
  let reload = $state(0);
  let error = $state('');
  let saving = $state(false);

  $effect(() => {
    const args = { host, hours };
    void revision;
    void reload;
    let active = true;
    error = '';
    invoke<Series>('history_series', args).then(data => {
      if (active) saved = { ...args, data };
    }).catch(e => { if (active) error = String(e); });
    return () => { active = false; };
  });

  async function retain(select: HTMLSelectElement) {
    const days = Number(select.value);
    saving = true;
    try {
      await invoke('history_set_retention', {days});
      reload++;
    } catch (e) {
      error = String(e);
      if (series) select.value = String(series.retention);
    }
    finally { saving = false; }
  }

  function time(at: number) {
    return new Date(at * 1000).toLocaleString([], {day:'2-digit',month:'2-digit',hour:'2-digit',minute:'2-digit'});
  }
  let networkMax = $derived(Math.max(1,...(series?.points.map(p => Math.max(p.net_rx ?? 0, p.net_tx ?? 0)) ?? [])));
</script>

<section class="history" aria-label={'История мониторинга ' + host}>
  <div class="controls">
    <div class="periods" aria-label="Период графика">
      {#each periods as [value, label]}
        <button aria-pressed={hours === value} onclick={() => hours = value}>{label}</button>
      {/each}
    </div>
    <label title="Срок хранения для всех серверов. Более старые записи удаляются автоматически.">Хранение
      <select aria-label="Срок хранения истории" disabled={saving || !series} value={series?.retention}
        onchange={e => retain(e.currentTarget)}>
        {#each [7,30,90] as days}<option value={days}>{days} дней</option>{/each}
      </select>
    </label>
  </div>
  {#if error || warning}<p class="error" role="alert">{error || warning}</p>{/if}
  {#if series?.points.some(p => p.cpu !== null)}
    <div class="plots">
      {#each charts as chart}
        {@const net = chart.keys.length === 2}
        {@const max = net ? networkMax : 100}
        <article>
          <div class="caption"><h2>{chart.title}</h2>
            {#if net}<small><i></i>RX <i class="tx"></i>TX</small>{:else}<small>%</small>{/if}
          </div>
          {#if net && !series.points.some(p => p.net_rx !== null || p.net_tx !== null)}
            <p class="unavailable">Нет сетевых измерений</p>
          {:else}
          <div class="graph">
            <div class="scale"><span>{net ? rate(max) : '100'}</span><span>0</span></div>
            <svg viewBox="0 0 360 86" preserveAspectRatio="none" role="img" aria-label={chart.title + ', ' + host}>
              <path class="grid" d="M0 4H360 M0 43H360 M0 82H360" />
              {#each chart.keys as key}
                <path class="line" class:tx={key === 'net_tx'} d={trace(series, key, max)} />
              {/each}
            </svg>
          </div>
          {/if}
          <div class="axis" title="Последнее успешное измерение в каждом интервале"><span>{time(series.start)}</span><span>{time(series.end)}</span></div>
        </article>
      {/each}
    </div>
  {:else if !error}<p class="empty">{series ? 'За этот период измерений нет' : 'Загрузка истории…'}</p>{/if}
</section>

<style>
  .history { overflow: auto; min-height: 0; flex: 1; }
  .controls,.periods,.caption,.axis,.controls label { display:flex; align-items:center; gap:6px; }
  .controls { justify-content:space-between; flex-wrap:wrap; gap:12px; margin-bottom:16px; }
  .periods { flex-wrap:wrap; }
  button,select { font:inherit; font-size:12px; color:var(--text); background:var(--surface); border:1px solid var(--line); border-radius:12px; padding:5px 9px; cursor:pointer; }
  button[aria-pressed="true"] { color:var(--active-text); background:var(--active); }
  small,label,.axis,.scale,.empty { color:var(--muted); font-size:11px; }
  .plots { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,245px),1fr)); gap:14px; }
  article { padding:16px; background:var(--panel); border:1px solid var(--line); border-radius:18px; min-width:0; }
  .caption,.axis { justify-content:space-between; }
  h2 { font-size:15px; margin:0; }
  .graph { margin-top:16px; display:flex; gap:6px; }
  .unavailable { height:86px; margin:16px 0 0; display:grid; place-items:center; color:var(--muted); font-size:11px; }
  .scale { display:flex; flex-direction:column; justify-content:space-between; font-variant-numeric:tabular-nums; }
  svg { height:86px; flex:1; min-width:0; }
  path { fill:none; vector-effect:non-scaling-stroke; }
  .grid { stroke:var(--line); }
  .line { stroke:var(--accent); stroke-width:2; stroke-linecap:round; }
  .line.tx { stroke:var(--text); stroke-dasharray:4 3; }
  small i { display:inline-block; width:12px; border-top:2px solid var(--accent); vertical-align:middle; }
  small i.tx { border-color:var(--text); border-top-style:dashed; margin-left:7px; }
  .axis { margin-top:8px; font-size:10px; }
  .error { color:var(--error); }
</style>
