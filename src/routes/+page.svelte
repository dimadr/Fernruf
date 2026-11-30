<script lang="ts">
  import { onMount } from 'svelte';
  import TerminalPane from '../lib/TerminalPane.svelte';
  let terminalVisible = $state(false);
  import { invoke } from '@tauri-apps/api/core';

  let servers = $state<string[]>([]);
  let selected = $state('');
  let alias = $state('');
  let output = $state('');
  let status = $state('Не подключён');
  let busy = $state(false);

  let online = $state(false);
  let importing = $state(false);
  let importStatus = $state('');
  let manual: string[] = [];

  async function importServers() {
    importing = true;
    try {
      const imported = await invoke<string[]>('ssh_aliases');
      servers = [...new Set([...imported, ...manual])];

      if (!servers.includes(selected)) {
        selectServer(servers[0] ?? '');
      }

      importStatus = 'Импортировано: ' + imported.length;
    } catch (e) {
      importStatus = String(e);
    } finally {
      importing = false;
    }
  }

  onMount(() => {
    void importServers();
  });


  function addServer() {
    const name = alias.trim();
    if (!/^[a-zA-Z0-9_.][a-zA-Z0-9_.-]*$/.test(name)) return;
    if (!servers.includes(name)) servers = [...servers, name];
    if (!manual.includes(name)) manual.push(name);
    selectServer(name);
    alias = '';
  }

  function selectServer(host: string) {
    selected = host;
    online = false;
    output = '';
    status = 'Не подключён';
  }

  async function probe(metrics: boolean) {
    busy = true;
    online = false;
    status = 'Подключение...';
    try {
      output = await invoke<string>('ssh_probe', {
        host: selected,
        metrics
      });
      online = true;
      status = 'SSH OK';
    } catch (e) {
      output = String(e);
      status = 'Ошибка подключения';
    } finally {
      busy = false;
    }
  }
</script>

<div class="app">
  <aside>
    <h2>SSH Manager</h2>
    <small>INFRASTRUCTURE</small>

    {#each servers as host}
      <button class:active={selected === host}
        disabled={busy || terminalVisible}
        onclick={() => selectServer(host)}>
        SSH / {host}
      </button>
    {/each}


    <button disabled={busy || terminalVisible || importing}
      onclick={importServers}>
      {importing ? 'Импорт...' : 'Обновить список'}
    </button>
    <p class="import-status">{importStatus}</p>

    <input bind:value={alias} placeholder="SSH-алиас" />
    <button disabled={busy || terminalVisible} onclick={addServer}>
      + Добавить сервер
    </button>
  </aside>

  <main class:terminal-open={terminalVisible}>
    <header>
      <div>
        <small>SERVER</small>
        <h1>{selected || 'Нет сервера'}</h1>
      </div>
      <span class:online>{status}</span>
    </header>

    <div class="actions">
      <button disabled={!selected || importing} onclick={() => terminalVisible = !terminalVisible}>
        {terminalVisible ? 'Закрыть терминал' : 'Терминал'}
      </button>
      <button disabled={busy || !selected || importing}
        onclick={() => probe(false)}>
        Проверить SSH
      </button>
      <button disabled={busy || !selected || importing}
        onclick={() => probe(true)}>
        Мониторинг
      </button>
    </div>

    <section>
      <h3>Server output</h3>
      <pre>{output || 'Нет данных'}</pre>
    </section>

    {#if terminalVisible}
      <TerminalPane host={selected} />
    {/if}

    <footer>OpenSSH · Local only · Zero telemetry</footer>
  </main>
</div>

<style>
  :global(body) {
    margin: 0;
    background: #292929;
    color: #ddd;
    font-family: system-ui, sans-serif;
  }

  .app { display: flex; min-height: 100vh; }

  aside {
    width: 200px;
    padding: 18px;
    background: #222;
    border-right: 1px solid #454545;
    flex-shrink: 0;
  }

  aside button, input {
    display: block;
    width: 100%;
    margin-top: 10px;
    box-sizing: border-box;
  }

  main { flex: 1; padding: 24px; min-width: 0; }
  header { display: flex; justify-content: space-between; }
  h1 { margin-top: 5px; }
  small { color: #999; letter-spacing: 1px; }
  .actions { display: flex; gap: 12px; }

  button, input {
    background: #353535;
    color: #ddd;
    border: 1px solid #555;
    border-radius: 6px;
    padding: 10px 14px;
  }

  button { cursor: pointer; }
  button:hover, button.active { background: #365448; }
  button:disabled { opacity: .5; cursor: default; }

  section {
    margin-top: 24px;
    padding: 18px;
    background: #353535;
    border: 1px solid #505050;
    border-radius: 8px;
  }

  pre {
    color: #a8d5b8;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: 12px;
  }

  .online { color: #81c5a0; }
  footer { margin-top: 20px; color: #888; font-size: 12px; }

  .app {
    height: 100vh;
    min-height: 0;
    overflow: hidden;
  }

  aside {
    overflow-y: auto;
  }

  main {
    display: flex;
    flex-direction: column;
    overflow-y: auto;
    box-sizing: border-box;
  }

  header, .actions, section, footer {
    flex-shrink: 0;
  }

  main.terminal-open section {
    max-height: 25vh;
    overflow-y: auto;
  }

  .import-status {
    font-size: 11px;
    color: #999;
    overflow-wrap: anywhere;
  }
</style>
