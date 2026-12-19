<script lang="ts">
  import { onMount } from 'svelte';
  import { Button } from '$lib/components/ui/button';
  import { Channel, invoke } from '@tauri-apps/api/core';
  import { bytes, join, ordered, parent, type Entry, type Side, type Sort } from './sftp';
  import { backend, t } from './i18n/index.svelte';
  let { host, password = false }: { host: string; password?: boolean } = $props();
  const sides: Side[] = ['local', 'remote'];
  // Подписи таблицы и единиц зависят от языка интерфейса.
  const columns = $derived<[Sort, string][]>([
    ['name', t('sftp.name')], ['size', t('sftp.size')], ['kind', t('sftp.kind')], ['mode', t('sftp.mode')], ['modified', t('sftp.modified')]
  ]);
  const kindLabels = $derived({ directory: t('sftp.kindDir'), file: t('sftp.kindFile'), link: t('sftp.kindLink'), other: t('sftp.kindOther') });
  const byteUnits = $derived(t('unit.bytes').split('|'));
  const other = (side: Side): Side => side === 'local' ? 'remote' : 'local';

  type Listing = { path: string; entries: Entry[]; warning?: string | null };
  type Pane = Listing & {
    address: string; selection: string[]; sort: Sort; desc: boolean; hidden: boolean; error: string;
  };
  type Action =
    | { type: 'list' }
    | { type: 'recover'; name: string }
    | { type: 'mkdir'; name: string }
    | { type: 'rename'; name: string; to: string }
    | { type: 'copy'; names: string[]; destination: string }
    | { type: 'delete'; names: string[]; confirmed: true };
  type Progress = { type: 'progress'; path: string; done: number; total: number; speed: number };
  type Conflict = { type: 'overwrite'; path: string; ticket: number };
  type Selection = { side: Side; names: string[] };
  type Edit = Selection & { type: 'mkdir' | 'rename' | 'delete' };

  function pane(): Pane {
    return { path: '', address: '', entries: [], selection: [], sort: 'name', desc: false, hidden: false, error: '' };
  }
  let panels = $state({ local: pane(), remote: pane() });
  let id = $state<number>();
  let op = 0, disposed = false;
  let busy = $state(true), error = $state(''), status = $state(t('sftp.connecting'));
  let progress = $state<Progress>(), conflict = $state<Conflict>();
  let edit = $state<Edit>(), input = $state(''), dragging = $state<Selection>();
  let ready = $derived(id !== undefined && !busy && !edit && !conflict);

  function control(control: object) {
    return invoke<void>('sftp_control', { id, control });
  }

  onMount(() => {
    async function start() {
      try {
        const session = await invoke<number>('sftp_open', { host });
        if (disposed) {
          await invoke('sftp_control', { id: session, control: { type: 'close' } });
          return;
        }
        id = session;
        await list('local', null);
        if (!disposed) await list('remote', null);
      } catch (e) {
        if (!disposed) error = String(e);
      } finally {
        if (!disposed) {
          busy = false;
          status = '';
        }
      }
    }
    // Запись только с паролем: фоновая сессия SFTP не может его ввести и не начинается.
    if (!password) void start();
    return () => {
      disposed = true;
      if (id !== undefined) void control({ type: 'close' }).catch(() => {});
    };
  });

  async function run(side: Side, path: string | null, action: Action) {
    if (disposed || id === undefined) throw Error(t('sftp.panelClosed'));
    const token = ++op;
    const updates = new Channel<Progress | Conflict>();
    updates.onmessage = event => {
      if (disposed || op !== token) return;
      if (event.type === 'overwrite') conflict = event;
      else progress = event;
    };
    return invoke<Listing | null>('sftp_run', { id, op: token, request: { side, path, action }, updates });
  }

  async function list(side: Side, path: string | null) {
    const panel = panels[side];
    try {
      const result = await run(side, path, { type: 'list' });
      if (disposed || !result) return;
      Object.assign(panel, result, { address: result.path, selection: [], error: result.warning ?? '' });
    } catch (e) {
      if (!disposed) {
        panel.error = String(e);
        panel.address = panel.path;
      }
    }
  }

  async function navigate(side: Side, path: string | null) {
    if (!ready) return;
    busy = true;
    status = t('sftp.reading');
    error = '';
    await list(side, path);
    busy = false;
    status = '';
  }

  async function act(side: Side, action: Action) {
    if (busy || disposed) return;
    busy = true;
    progress = undefined;
    error = '';
    status = action.type === 'copy' ? t('sftp.transferring') : t('sftp.running');
    try {
      await run(side, panels[side].path, action);
    } catch (e) {
      if (!disposed) error = String(e);
    } finally {
      conflict = undefined;
      progress = undefined;
      if (!disposed) {
        const changed = action.type === 'copy' ? other(side) : side;
        status = t('sftp.refreshing');
        await list(changed, panels[changed].path);
        status = error ? '' : t('sftp.done');
        busy = false;
      }
    }
  }

  function toggle(side: Side, name: string) {
    const panel = panels[side];
    panel.selection = panel.selection.includes(name)
      ? panel.selection.filter(n => n !== name) : [...panel.selection, name];
  }

  function sort(side: Side, key: Sort) {
    const panel = panels[side];
    panel.desc = panel.sort === key && !panel.desc;
    panel.sort = key;
  }

  function hidden(side: Side) {
    const panel = panels[side];
    panel.hidden = !panel.hidden;
    if (!panel.hidden) panel.selection = panel.selection.filter(n => !n.startsWith('.'));
  }

  function transfer(side: Side, names = panels[side].selection) {
    const destination = panels[other(side)].path;
    if (ready && names.length && destination) void act(side, { type: 'copy', names: [...names], destination });
  }

  function beginEdit(side: Side, type: Edit['type']) {
    const names = [...panels[side].selection];
    input = type === 'rename' ? names[0] : '';
    edit = { type, side, names };
  }

  function submit() {
    if (!edit) return;
    const { side, type, names } = edit;
    edit = undefined;
    if (type === 'delete') void act(side, { type, names, confirmed: true });
    else if (type === 'mkdir') void act(side, { type, name: input });
    else void act(side, { type, name: names[0], to: input });
  }

  function answer(replace: boolean) {
    if (!conflict) return;
    const ticket = conflict.ticket;
    conflict = undefined;
    void control({ type: 'answer', op, ticket, replace }).catch(e => error = String(e));
  }

  function drag(event: DragEvent, side: Side, name: string) {
    if (!ready || !event.dataTransfer) {
      event.preventDefault();
      return;
    }
    const panel = panels[side];
    if (!panel.selection.includes(name)) panel.selection = [name];
    dragging = { side, names: [...panel.selection] };
    event.dataTransfer.effectAllowed = 'copy';
    event.dataTransfer.setData('application/x-omny-sftp', side);
  }

  function drop(event: DragEvent, side: Side) {
    event.preventDefault();
    const selection = dragging;
    dragging = undefined;
    if (selection && side !== selection.side) transfer(selection.side, selection.names);
  }
</script>

{#if password}
  <p class="error" role="alert">{t('sftp.password')}</p>
{:else}
<div class="manager">
  <div class="panes">
    {#each sides as side (side)}
      {@const p=panels[side]}
      {@const visible=ordered(p.entries,p.hidden,p.sort,p.desc)}
      <section aria-label={side==='local'?t('sftp.localFs'):t('sftp.remoteFs')}
        class:target={dragging && dragging.side!==side}
        ondragover={e=>{if(dragging && dragging.side!==side)e.preventDefault()}} ondrop={e=>drop(e,side)}>
        <div class="heading"><h2>{side==='local'?t('sftp.local'):t('sftp.remote')}</h2></div>
        <form class="address" onsubmit={e=>{e.preventDefault();void navigate(side,p.address)}}>
          <Button type="button" variant="unstyled" class="fr-btn-sftp" aria-label={t('sftp.up')} title={t('sftp.up')} disabled={!ready || !p.path || p.path==='/'} onclick={()=>navigate(side,parent(p.path))}>↑</Button>
          <input aria-label={t('sftp.address')} bind:value={p.address} placeholder="/" disabled={!ready} />
          <Button type="button" variant="unstyled" class="fr-btn-sftp" aria-label={t('sftp.refresh')} title={t('sftp.refresh')} disabled={!ready} onclick={()=>navigate(side,p.path||null)}>↻</Button>
        </form>
        <div class="tools">
          <Button type="button" variant="unstyled" class="fr-btn-sftp" disabled={!ready || !p.path} onclick={()=>beginEdit(side,'mkdir')}>{t('sftp.mkdir')}</Button>
          <Button type="button" variant="unstyled" class="fr-btn-sftp" disabled={!ready || p.selection.length!==1} onclick={()=>beginEdit(side,'rename')}>{t('sftp.rename')}</Button>
          <Button type="button" variant="unstyled" class="fr-btn-sftp" disabled={!ready || !p.selection.length} onclick={()=>beginEdit(side,'delete')}>{t('sftp.delete')}</Button>
          <label><input type="checkbox" checked={p.hidden} disabled={!ready} onchange={()=>hidden(side)} /> {t('sftp.hidden')}</label>
        </div>
        {#if side === 'remote'}
          {#each p.entries.filter(entry => entry.kind === 'directory' && /^\.fernruf-upload-[0-9a-f-]{36}$/.test(entry.name)) as entry}
            <Button type="button" variant="unstyled" class="fr-btn-sftp" disabled={!ready} onclick={() => act(side, { type: 'recover', name: entry.name })}>
              {t('sftp.recoverOriginal')} · {entry.name}
            </Button>
          {/each}
        {/if}
        {#if p.error}<p class="error" role="alert">{backend(p.error)}</p>{/if}
        <div class="files">
          <table>
            <thead><tr><th><input type="checkbox" aria-label={t('sftp.selectAll')} disabled={!ready || !visible.length}
              checked={visible.length>0 && p.selection.length===visible.length}
              onchange={e=>p.selection=e.currentTarget.checked?visible.map(f=>f.name):[]} /></th>
              {#each columns as [key,label]}<th aria-sort={p.sort===key?(p.desc?'descending':'ascending'):'none'}><Button type="button" variant="unstyled" class="fr-btn-sftp sort" onclick={()=>sort(side,key)}>{label}{p.sort===key?(p.desc?' ↓':' ↑'):''}</Button></th>{/each}
            </tr></thead>
            <tbody>{#each visible as f (f.name)}
              <tr class:selected={p.selection.includes(f.name)} draggable={ready} ondragstart={e=>drag(e,side,f.name)} ondragend={()=>dragging=undefined}>
                <td><input type="checkbox" disabled={!ready} aria-label={t('sftp.select', { name: f.name })} checked={p.selection.includes(f.name)} onchange={()=>toggle(side,f.name)} /></td>
                <td><Button type="button" variant="unstyled" class="fr-btn-sftp name" disabled={!ready} title={f.name} onclick={()=>f.kind==='directory'?navigate(side,join(p.path,f.name)):toggle(side,f.name)}>
                  {#if f.kind==='directory'}<span aria-hidden="true">▸ </span>{/if}{f.name}</Button></td>
                <td>{f.kind==='directory'?'—':bytes(f.size, byteUnits)}</td><td>{kindLabels[f.kind]}</td>
                <td>{f.mode===null?'—':f.mode.toString(8).padStart(3,'0')}</td>
                <td>{f.modified===null?'—':new Date(f.modified*1000).toLocaleString()}</td>
              </tr>
            {/each}</tbody>
          </table>
          {#if p.path && !p.error && !visible.length}<p>{t('sftp.emptyDir')}</p>{/if}
        </div>
        <div class="foot"><small>{t('sftp.selected', { selected: p.selection.length, total: visible.length })}</small>
          <Button type="button" variant="unstyled" class="fr-btn-sftp transfer" disabled={!ready || !p.selection.length || !panels[other(side)].path} onclick={()=>transfer(side)}>{side==='local'?t('sftp.upload'):t('sftp.download')}</Button>
        </div>
      </section>
    {/each}
  </div>
  {#if edit}
    <form class="prompt" onsubmit={e=>{e.preventDefault();submit()}}>
      {#if edit.type==='delete'}
        <strong>{edit.names.length===1
          ? t('sftp.deleteOne', { name: edit.names[0], where: edit.side==='local'?t('sftp.here'):t('sftp.there') })
          : t('sftp.deleteMany', { count: edit.names.length, where: edit.side==='local'?t('sftp.here'):t('sftp.there') })}</strong>
      {:else}
        <label>{edit.type==='mkdir'?t('sftp.newFolder'):t('sftp.newName')} <input bind:value={input} required /></label>
      {/if}
      <Button type="button" variant="unstyled" class="fr-btn-sftp" onclick={()=>edit=undefined}>{t('app.cancel')}</Button>
      <Button type="submit" variant="unstyled" class={['fr-btn-sftp', { 'fr-btn-danger': edit.type==='delete' }]} disabled={edit.type!=='delete' && (!input || input==='.' || input==='..' || input.includes('/'))}>{edit.type==='delete'?t('sftp.delete'):edit.type==='mkdir'?t('sftp.create'):t('sftp.rename')}</Button>
    </form>
  {:else if conflict}
    <div class="prompt" role="alert"><strong>{t('sftp.replace', { name: conflict.path })}</strong><Button type="button" variant="unstyled" class="fr-btn-sftp" onclick={()=>answer(false)}>{t('app.cancel')}</Button><Button type="button" variant="unstyled" class="fr-btn-sftp fr-btn-danger" onclick={()=>answer(true)}>{t('sftp.replaceYes')}</Button></div>
  {:else if status}
    <div class="progress" role="status">
      <span>{progress?progress.path:status}</span>
      {#if progress}<progress max={Math.max(progress.total,1)} value={progress.done}></progress><small>{bytes(progress.done, byteUnits)} / {bytes(progress.total, byteUnits)} · {bytes(progress.speed, byteUnits)}{t('sftp.perSecond')}</small>{/if}
      {#if busy && id!==undefined}<Button type="button" variant="unstyled" class="fr-btn-sftp" onclick={()=>control({type:'cancel',op}).catch(e=>error=String(e))}>{t('app.cancel')}</Button>{/if}
    </div>
  {/if}
  {#if error}<p class="error" role="alert">{backend(error)}</p>{/if}
</div>
{/if}

<style>
  .manager,.panes,section,.files{min-height:0;min-width:0}
  .manager{display:flex;flex-direction:column;flex:1;gap:10px;overflow:auto}
  .panes{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:10px;flex:1}
  section{display:flex;flex-direction:column;background:var(--panel);border:1px solid var(--line);border-radius:16px;overflow:hidden}
  section.target{border-color:var(--ring)}
  .heading,.address,.tools,.foot,.prompt,.progress{display:flex;align-items:center;gap:6px}
  .heading,.foot{justify-content:space-between;padding:10px 12px}
  h2{margin:0;font-size:15px;overflow:hidden;text-overflow:ellipsis}
  small,p,label,td{font-size:11px}
  small,p,label{color:var(--muted-foreground)}
  .address,.tools{margin:0 10px 7px}.address input{flex:1;font-size:12px;border-radius:9px;padding:4px 7px}
  .prompt input{border-radius:9px;padding:4px 7px}
  .tools,.prompt,.progress{flex-wrap:wrap}
  label{display:inline-flex;align-items:center;gap:3px}input[type=checkbox],progress{accent-color:var(--ring)}
  .files{flex:1;overflow:auto;border-block:1px solid var(--line)}
  table{width:100%;border-collapse:separate;border-spacing:0;text-align:left;white-space:nowrap;font-variant-numeric:tabular-nums}
  th{position:sticky;top:0;background:var(--panel);border-bottom:1px solid var(--line)}
  td,th{padding:3px 6px}
  .selected{background:var(--surface)}
  .prompt,.progress{border:1px solid var(--line);border-radius:12px;padding:9px;background:var(--panel)}
  .prompt strong,.progress span{overflow-wrap:anywhere;flex:1;min-width:7em;font-size:12px}
  .prompt strong{white-space:pre-wrap;unicode-bidi:plaintext}.error{color:var(--error)}p{margin:7px 10px;overflow-wrap:anywhere}
</style>
