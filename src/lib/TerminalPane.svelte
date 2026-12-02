<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke, Channel } from '@tauri-apps/api/core';
  import type { Terminal } from '@xterm/xterm';
  import '@xterm/xterm/css/xterm.css';

  let { host, locked = false }: { host: string; locked?: boolean } = $props();
  let viewport: HTMLDivElement;
  let status = $state('Подключение...');
  let active: Terminal | undefined;
  let ended = false;

  $effect(() => {
    const term = active;
    if (!term) return;
    if (locked) {
      term.blur();
      // Reset also drops the scrollback so no server output remains readable.
      term.reset();
      term.options.disableStdin = true;
      status = 'Заблокировано';
    } else if (!ended) {
      term.options.disableStdin = false;
      status = 'SSH-сессия запущена';
    }
  });

  type TerminalEvent =
    | { type: 'output'; id: number; sequence: number; data: number[] }
    | { type: 'exit'; code: number };

  onMount(() => {
    let terminal: Terminal | undefined;
    let observer: ResizeObserver | undefined;
    let id: number | undefined;
    let disposed = false;
    let queue = Promise.resolve();

    const inputLimit = 65536;
    let queuedInput = 0;
    const encoder = new TextEncoder();

    function send(text: string) {
      const target = id;
      if (target === undefined || disposed || ended || locked) return;

      if (text.length > inputLimit - queuedInput) {
        status = 'Ввод не отправлен: очередь превышает 64 КиБ';
        return;
      }
      const data = encoder.encode(text);
      if (data.length > inputLimit - queuedInput) {
        status = 'Ввод не отправлен: очередь превышает 64 КиБ';
        return;
      }
      queuedInput += data.length;
      queue = queue.then(async () => {
        for (let offset = 0; offset < data.length; offset += 8192) {
          if (disposed || ended || locked) return;
          await invoke<void>('terminal_write', {
            id: target,
            data: Array.from(data.subarray(offset, offset + 8192))
          });
        }
      }).catch(e => {
        if (!disposed && !ended) status = String(e);
      }).finally(() => { queuedInput -= data.length; });
    }

    async function start() {
      const generation = await invoke<number>('terminal_generation');
      const { Terminal } = await import('@xterm/xterm');
      const { FitAddon } = await import('@xterm/addon-fit');

      if (disposed) return;

      const term = new Terminal({
        cursorBlink: true,
        disableStdin: true,
        fontSize: 13,
        fontFamily: 'Menlo, Monaco, monospace',
        scrollback: 10000,
        theme: {
          background: '#202020',
          foreground: '#dddddd',
          cursor: '#91b8a5',
          selectionBackground: '#365448'
        }
      });

      terminal = term;
      active = term;
      term.options.disableStdin = locked;

      const fit = new FitAddon();
      term.loadAddon(fit);
      term.open(viewport);
      fit.fit();

      const channel = new Channel<TerminalEvent>();

      channel.onmessage = event => {
        if (disposed) return;

        if (event.type === 'output') {
          if (locked) {
            // Keep the PTY flow moving, but never render or retain output while locked.
            void invoke('terminal_ack', { id: event.id, sequence: event.sequence })
              .catch(console.error);
            return;
          }
          term.write(new Uint8Array(event.data), () => {
            if (disposed) return;
            void invoke('terminal_ack', { id: event.id, sequence: event.sequence }).catch(e => {
              status = String(e);
              void invoke('terminal_close', { id: event.id }).catch(console.error);
            });
          });
        } else {
          ended = true;
          term.options.disableStdin = true;
          status = `Сессия завершена (${event.code})`;
        }
      };

      term.onData(send);

      const sessionId = await invoke<number>('terminal_open', {
        host, generation,
        cols: term.cols,
        rows: term.rows,
        channel
      });

      if (disposed) {
        await invoke('terminal_close', { id: sessionId });
        return;
      }

      id = sessionId;

      if (locked) {
        status = 'Заблокировано';
        term.options.disableStdin = true;
      } else if (!ended) {
        status = 'SSH-сессия запущена';
        term.options.disableStdin = false;
        term.focus();
      }

      observer = new ResizeObserver(() => {
        if (disposed || ended || locked) return;
        fit.fit();

        invoke('terminal_resize', {
          id: sessionId,
          cols: term.cols,
          rows: term.rows
        }).catch(console.error);
      });

      observer.observe(viewport);
    }

    start().catch(e => {
      if (!disposed) status = String(e);
    });

    return () => {
      disposed = true;
      observer?.disconnect();
      terminal?.dispose();
      active = undefined;

      if (id !== undefined) {
        void invoke('terminal_close', { id }).catch(console.error);
      }
    };
  });
</script>

<div class="terminal-panel">
  <div class="terminal-header">
    <strong>SSH / {host}</strong>
    <span>{status}</span>
  </div>
  <div class="terminal-wrapper"><div class="terminal" bind:this={viewport}></div></div>
</div>

<style>
  .terminal-panel {
    margin-top: 20px;
    background: #202020;
    border: 1px solid #454545;
    border-radius: 16px;
    overflow: hidden;
  }

  .terminal-header {
    display: flex;
    justify-content: space-between;
    padding: 12px 16px;
    background: #303030;
    font-size: 12px;
    color: #bcbcbc;
  }

  .terminal {
    height: 100%;
    width: 100%;
    padding: 0;
    box-sizing: border-box;
  }

  .terminal-panel {
    display: flex;
    flex-direction: column;
    flex: 1 1 0;
    min-height: 180px;
  }

  .terminal-header {
    flex-shrink: 0;
  }

  .terminal-wrapper {
    flex: 1;
    min-height: 0;
    min-width: 0;
    padding: 12px;
    box-sizing: border-box;
    overflow: hidden;
  }
</style>
