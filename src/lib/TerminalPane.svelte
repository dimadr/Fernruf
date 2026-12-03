<script lang="ts">
  // One SSH tab. The pane is never unmounted while its tab is open, so xterm keeps the
  // session's scrollback in memory; hidden tabs are hidden with `display:none`.
  import { onMount } from 'svelte';
  import { invoke, Channel } from '@tauri-apps/api/core';
  import type { Terminal } from '@xterm/xterm';
  import '@xterm/xterm/css/xterm.css';

  let { tabId, host, locked = false, visible = false, onState }: {
    tabId: number;
    host: string;
    locked?: boolean;
    visible?: boolean;
    onState?: (tabId: number, state: 'connected' | 'exited', exitCode: number | null) => void;
  } = $props();

  let viewport: HTMLDivElement;
  let status = $state('Подключение...');
  let warning = $state('');
  let activeTerminal: Terminal | undefined;
  let ended = false;
  let fitAddon: { fit(): void } | undefined;
  let terminal: Terminal | undefined;
  let sessionId: number | undefined;
  let disposed = false;

  const emit = (state: 'connected' | 'exited', code: number | null) => onState?.(tabId, state, code);

  $effect(() => {
    const term = activeTerminal;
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

  // A hidden tab has no measurable size; fit it when it is shown.
  async function refit() {
    if (disposed || ended || locked || !fitAddon || sessionId === undefined || !terminal) return;
    fitAddon.fit();
    await invoke('terminal_resize', { id: sessionId, cols: terminal.cols, rows: terminal.rows }).catch(console.error);
  }
  $effect(() => {
    if (visible && activeTerminal && !ended && !locked) void refit();
  });

  type TerminalEvent =
    | { type: 'output'; id: number; sequence: number; data: number[] }
    | { type: 'exit'; code: number };

  onMount(() => {
    let observer: ResizeObserver | undefined;
    let id: number | undefined;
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
      activeTerminal = term;
      term.options.disableStdin = locked;

      const fit = new FitAddon();
      fitAddon = fit;
      term.loadAddon(fit);
      term.open(viewport);
      if (visible) fit.fit();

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
          emit('exited', event.code);
        }
      };

      term.onData(send);

      const opened = await invoke<number>('terminal_open', {
        host, generation,
        cols: term.cols,
        rows: term.rows,
        channel
      });

      if (disposed) {
        await invoke('terminal_close', { id: opened });
        return;
      }

      id = opened;
      sessionId = opened;

      if (locked) {
        status = 'Заблокировано';
        term.options.disableStdin = true;
      } else if (!ended) {
        status = 'SSH-сессия запущена';
        term.options.disableStdin = false;
        if (visible) term.focus();
        emit('connected', null);
      }

      observer = new ResizeObserver(() => { void refit(); });
      observer.observe(viewport);
    }

    start().catch(e => {
      if (!disposed) {
        status = String(e);
        emit('exited', null);
      }
    });

    return () => {
      disposed = true;
      observer?.disconnect();
      terminal?.dispose();
      activeTerminal = undefined;

      if (sessionId !== undefined) {
        void invoke('terminal_close', { id: sessionId }).catch(console.error);
      }
    };
  });

  // Local forwarding conflicts are reported before the session opens; the session
  // itself still starts and OpenSSH prints its own message in the terminal.
  $effect(() => {
    if (!host) return;
    let cancelled = false;
    void invoke<Array<{ rule: string; bind: string; port: number }>>('terminal_forwardings', { alias: host })
      .then(conflicts => {
        if (cancelled || !conflicts.length) return;
        const ports = [...new Set(conflicts.map(c => c.port))].join(', ');
        warning = `Локальный порт ${ports} уже занят — проброс не запустится: ` +
          conflicts.map(c => c.rule).join('; ');
      })
      .catch(() => {});
    return () => { cancelled = true; };
  });
</script>

<div class="terminal-panel" class:hidden-tab={!visible}>
  <div class="terminal-header">
    <strong>SSH / {host}</strong>
    <span class:warning={!!warning}>{warning || status}</span>
  </div>
  {#if warning}
    <div class="forwarding-note" role="status">{warning}</div>
  {/if}
  <div class="terminal-wrapper"><div class="terminal" bind:this={viewport}></div></div>
</div>

<style>
  .terminal-panel {
    display: flex;
    flex-direction: column;
    flex: 1 1 0;
    min-height: 180px;
    margin-top: 20px;
    background: #202020;
    border: 1px solid #454545;
    border-radius: 16px;
    overflow: hidden;
  }
  /* Hidden tabs keep their DOM (and scrollback) but take no space and keep no focus. */
  .terminal-panel.hidden-tab { display: none; }

  .terminal-header {
    flex-shrink: 0;
    display: flex;
    justify-content: space-between;
    gap: 12px;
    padding: 12px 16px;
    background: #303030;
    font-size: 12px;
    color: #bcbcbc;
  }
  .terminal-header .warning { color: #d5b66a; }

  .forwarding-note {
    flex-shrink: 0;
    padding: 8px 16px;
    background: #2a251c;
    border-bottom: 1px solid #454545;
    color: #d5b66a;
    font-size: 11px;
    line-height: 1.45;
  }

  .terminal {
    height: 100%;
    width: 100%;
    padding: 0;
    box-sizing: border-box;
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
