<script lang="ts">
  // Одна вкладка терминала: SSH-сессия или локальная оболочка. Компонент ничего не знает
  // о вкладках и раскладке — в 0.8 разделение покажет несколько таких панелей рядом.
  // Панель не размонтируется, пока открыта вкладка: xterm хранит буфер прокрутки,
  // скрытые вкладки скрываются через `display:none`.
  import { onMount } from 'svelte';
  import { invoke, Channel } from '@tauri-apps/api/core';
  import type { Terminal } from '@xterm/xterm';
  import { backend, failure, t } from './i18n/index.svelte';
  import '@xterm/xterm/css/xterm.css';

  let { tabId, kind = 'ssh', host, locked = false, visible = false, focused = visible, onFocus, onState }: {
    tabId: number;
    kind?: 'ssh' | 'local';
    host: string;
    locked?: boolean;
    visible?: boolean;
    focused?: boolean;
    onFocus?: () => void;
    onState?: (tabId: number, state: 'connected' | 'exited', exitCode: number | null) => void;
  } = $props();

  let viewport: HTMLDivElement;
  let phase = $state<'connecting' | 'running' | 'locked' | 'exited'>('connecting');
  let exitCode = $state<number | null>(null);
  // Текст от OpenSSH или бэкенда, который пока не удалось отправить ввод.
  let notice = $state('');
  let warning = $state('');
  let fitAddon: { fit(): void } | undefined;
  let terminal = $state.raw<Terminal>();
  let sessionId: number | undefined;
  let disposed = false;
  let ended = false;
  let fitTimer: number | undefined;
  let lockEpoch = 0;
  // Размер, о котором знает PTY: повторные запросы не отправляются.
  let sent = { cols: 0, rows: 0 };

  const title = $derived(kind === 'local' ? t('tabs.terminal') : t('term.sshTitle', { host }));
  const status = $derived(
    phase === 'connecting' ? t('term.connecting')
      : phase === 'locked' ? t('term.locked')
      : phase === 'exited' ? t('term.exited', { code: exitCode ?? 255 })
      : t('term.running')
  );

  const emit = (state: 'connected' | 'exited', code: number | null) => onState?.(tabId, state, code);

  let wasLocked = false;
  $effect(() => {
    const term = terminal;
    if (!term) return;
    if (locked) {
      wasLocked = true;
      lockEpoch++;
      term.blur();
      // Reset also drops the scrollback so no server output remains readable.
      term.reset();
      term.options.disableStdin = true;
      if (!ended) phase = 'locked';
    } else if (!ended && sessionId !== undefined) {
      term.options.disableStdin = false;
      phase = 'running';
      if (wasLocked) {
        // The screen was cleared on lock and nothing redraws it by itself. Say that the
        // session goes on, and announce the size again so that a full-screen program repaints.
        wasLocked = false;
        term.writeln(`\x1b[90m${t('term.unlocked')}\x1b[0m`);
        sent = { cols: 0, rows: 0 };
        void refit();
      }
    }
  });

  // Подгонка xterm и PTY: скрытая вкладка не имеет размера, поэтому её не трогаем —
  // иначе удалённая оболочка получит терминал в одну строку.
  async function refit() {
    if (disposed || ended || locked || !visible || !fitAddon || sessionId === undefined || !terminal) return;
    fitAddon.fit();
    if (terminal.cols === sent.cols && terminal.rows === sent.rows) return;
    sent = { cols: terminal.cols, rows: terminal.rows };
    await invoke('terminal_resize', { id: sessionId, cols: terminal.cols, rows: terminal.rows }).catch(() => {});
  }

  // Перетаскивание разделителя и изменение окна дают десятки событий: PTY меняет
  // размер не чаще, чем xterm успевает пересчитать, и соединение не страдает.
  function scheduleFit() {
    if (fitTimer !== undefined) return;
    fitTimer = window.setTimeout(() => {
      fitTimer = undefined;
      void refit();
    }, 40);
  }

  $effect(() => {
    if (visible && terminal && !locked && !ended) void refit();
  });

  $effect(() => {
    if (visible && focused && terminal && !locked && !ended) terminal.focus();
  });

  type TerminalEvent =
    | { type: 'output'; id: number; sequence: number; data: number[] }
    | { type: 'exit'; code: number };

  onMount(() => {
    let observer: ResizeObserver | undefined;
    let queue = Promise.resolve();

    const inputLimit = 65536;
    let queuedInput = 0;
    const encoder = new TextEncoder();

    function send(text: string) {
      const target = sessionId;
      if (target === undefined || disposed || ended || locked) return;
      const inputEpoch = lockEpoch;

      if (text.length > inputLimit - queuedInput) {
        notice = t('term.inputDropped');
        return;
      }
      const data = encoder.encode(text);
      if (data.length > inputLimit - queuedInput) {
        notice = t('term.inputDropped');
        return;
      }
      queuedInput += data.length;
      queue = queue.then(async () => {
        for (let offset = 0; offset < data.length; offset += 8192) {
          if (disposed || ended || locked || inputEpoch !== lockEpoch) return;
          await invoke<void>('terminal_write', {
            id: target,
            data: Array.from(data.subarray(offset, offset + 8192))
          });
        }
      }).catch(e => {
        if (!disposed && !ended) notice = backend(String(e));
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

      term.options.disableStdin = locked;

      const fit = new FitAddon();
      fitAddon = fit;
      term.loadAddon(fit);
      term.open(viewport);
      terminal = term;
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
          const outputEpoch = lockEpoch;
          term.write(new Uint8Array(event.data), () => {
            if (disposed) return;
            // xterm may finish parsing queued output after the lock reset.
            if (locked || outputEpoch !== lockEpoch) term.reset();
            void invoke('terminal_ack', { id: event.id, sequence: event.sequence }).catch(e => {
              notice = backend(String(e));
              void invoke('terminal_close', { id: event.id }).catch(console.error);
            });
          });
        } else {
          ended = true;
          exitCode = event.code;
          term.options.disableStdin = true;
          phase = 'exited';
          emit('exited', event.code);
        }
      };

      term.onData(send);

      const opened = await invoke<number>('terminal_open', {
        kind, host, generation,
        cols: term.cols,
        rows: term.rows,
        channel
      });

      if (disposed) {
        await invoke('terminal_close', { id: opened });
        return;
      }

      sessionId = opened;
      sent = { cols: term.cols, rows: term.rows };

      if (locked) {
        phase = 'locked';
        term.options.disableStdin = true;
      } else if (!ended) {
        term.options.disableStdin = false;
        phase = 'running';
        if (visible && focused) term.focus();
        emit('connected', null);
      }

      observer = new ResizeObserver(scheduleFit);
      observer.observe(viewport);
    }

    start().catch(e => {
      if (!disposed) {
        notice = failure(e);
        emit('exited', null);
      }
    });

    return () => {
      disposed = true;
      if (fitTimer !== undefined) window.clearTimeout(fitTimer);
      observer?.disconnect();
      terminal?.dispose();
      terminal = undefined;

      if (sessionId !== undefined) {
        void invoke('terminal_close', { id: sessionId }).catch(console.error);
      }
    };
  });

  // Конфликт локальных портов проверяется до открытия сессии: сама сессия всё равно
  // стартует, а OpenSSH печатает своё сообщение в терминале.
  $effect(() => {
    if (!host || kind !== 'ssh') return;
    let cancelled = false;
    void invoke<Array<{ rule: string; bind: string; port: number }>>('terminal_forwardings', { alias: host })
      .then(conflicts => {
        if (cancelled) return;
        warning = conflicts.length
          ? t('term.portBusy', {
              ports: [...new Set(conflicts.map(c => c.port))].join(', '),
              rules: conflicts.map(c => c.rule).join('; ')
            })
          : '';
      })
      .catch(() => {});
    return () => { cancelled = true; };
  });
</script>

<div class="terminal-panel" class:hidden-tab={!visible} onfocusin={onFocus}>
  <div class="terminal-header">
    <strong>{title}</strong>
    <span class:warning={!!(warning || notice)}>{notice || status}</span>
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
    min-height: 0;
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
    padding: 8px 16px;
    background: #303030;
    font-size: 12px;
    color: #bcbcbc;
  }
  .terminal-header span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .terminal-header .warning { color: #e3c57a; }

  .forwarding-note {
    flex-shrink: 0;
    padding: 8px 16px;
    background: #2a251c;
    border-bottom: 1px solid #454545;
    color: #e3c57a;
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
