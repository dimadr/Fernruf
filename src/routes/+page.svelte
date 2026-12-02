<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import HistoryPanel from '../lib/HistoryPanel.svelte';
  import { readView, replay, type Choice, type View } from '../lib/sync-view';
  import SettingsPanel from '../lib/SettingsPanel.svelte';
  import SftpPanel from '../lib/SftpPanel.svelte';
  import TerminalPane from '../lib/TerminalPane.svelte';
  import { remainingDelay, validPin, type LockStatus } from '../lib/app-lock';
  import { closeView, openSettings as enterSettings, selectServer, type Panel, type View as PaneView } from '../lib/server-selection';

  import { DashboardMonitor, failure, intervals, readPreferences, readSample, sampleKey, settingsKey,
    type HostState, type Interval, type Metrics } from '../lib/monitor';

  let servers = $state<string[]>([]);
  let selected = $state('');
  let query = $state('');
  let alias = $state('');
  let light = $state(false);
  let collapsed = $state(false);
  let terminalVisible = $state(false);
  let sftpHost = $state('');
  let sessionHost = $state('');
  let cardsElement: HTMLDivElement | undefined = $state();
  let historyVisible = $state(false);
  let settingsVisible = $state(false);
  let settingsBusy = $state(false);
  let stateToken = $state<string | null>(null);
  let localSettingsReady = $state(false);
  let recoverOnImport = true;
  let syncBase: View | undefined;
  let historyRevision = $state(0);
  let keyHost = $state('');
  let keys = $state<string[]>([]);
  let key = $state('');
  let importing = $state(false);
  let discovered = $state(false);
  let discoveredHosts = $state<string[]>([]);
  let importError = $state('');
  let prefs = $state(readPreferences(null));
  let storageError = $state('');
  let lockState = $state<LockStatus | null>(null);
  let unlockPin = $state('');
  let unlockError = $state('');
  let unlocking = $state(false);
  let biometricBusy = $state(false);
  let clock = $state(Date.now());
  let lockSyncAt = $state(Date.now());
  let lastTouch = 0;
  let retry = $derived(lockState?.locked
    ? remainingDelay(lockState.retry_after_secs, (clock - lockSyncAt) / 1000)
    : 0);
  let enabled = $derived(new Set(prefs.enabled));
  let locked = $derived(new Set(prefs.locked));
  let monitor: DashboardMonitor | undefined;
  let dashboard = $derived({
    ready: discovered && !importing && localSettingsReady,
    stateToken,
    discovered: discoveredHosts.filter(h => !prefs.manual.includes(h)),
    profiles: servers.map(alias => ({ alias })),
    settings: {
      theme: light ? 'light' : 'dark',
      monitor_interval: prefs.interval,
      monitor_enabled: [...prefs.enabled]
    }
  });

  const states = new SvelteMap<string, HostState>();

  let filtered = $derived(
    servers.filter(h =>
      h.toLowerCase().includes(query.toLowerCase()))
  );

  let online = $derived(
    servers.filter(h => states.get(h)?.state === 'ok').length
  );

  function info(host: string): HostState {
    return states.get(host) ?? { state: locked.has(host) ? 'locked' : 'unknown' };
  }

  async function importServers() {
    if (importing) return;
    discovered = false;
    importing = true;
    importError = '';
    try {
      const hosts = await invoke<string[]>('ssh_aliases');
      if (!monitor) return;
      discovered = true;
      discoveredHosts = [...new Set(hosts)];
      servers = [...new Set([...hosts, ...prefs.manual])];
      if (recoverOnImport && localSettingsReady) {
        recoverOnImport = false;
        try {
          const saved = await invoke<{state_token: string | null; state: SyncedState}>('sync_status');
          if (monitor && saved.state_token && saved.state_token !== stateToken) {
            if (!applySynced(saved.state, saved.state_token, true)) storageError = 'Два окна изменили настройки. Откройте настройки синхронизации.';
          }
        } catch { /* Settings retries local recovery before it can submit another snapshot. */ }
      }
      if (!servers.includes(selected)) {
        selected = servers[0] ?? '';
        if (!selected) historyVisible = false;
      }
    } catch (e) {
      importError = String(e);
    } finally {
      importing = false;
      configureMonitor();
    }
  }

  onMount(() => {
    try {
      const stored = localStorage.getItem(settingsKey);
      prefs = readPreferences(stored);
      const receipt = stored ? JSON.parse(stored) : null;
      stateToken = receipt?.syncToken ?? null;
      syncBase = readView(receipt?.syncBase);
      light = localStorage.getItem('theme') === 'light';
      localSettingsReady = true;
      for (const host of prefs.enabled) {
        const sample = readSample(localStorage.getItem(sampleKey(host)));
        if (sample) states.set(host, { ...info(host), ...sample });
      }
    } catch { storageError = 'Локальные настройки недоступны'; }
    servers = [...prefs.manual];
    monitor = new DashboardMonitor(collect, (host, error) => {
      const next = failure(info(host), error);
      states.set(host, next);
      if (next.state === 'locked') setLocked(host, true);
    });
    void refreshLock().then(() => {
      // Sensitive commands are rejected while locked, so wait for the state first.
      if (!lockState?.locked) void importServers();
    });
    let unlistenLock: (() => void) | undefined;
    let disposed = false;
    void listen('applock-locked', () => {
      unlockPin = '';
      unlockError = '';
      void refreshLock();
    }).then(unlisten => {
      if (disposed) unlisten();
      else unlistenLock = unlisten;
    });
    function activity() {
      markActivity();
    }
    function onKeydown(event: KeyboardEvent) {
      if (event.metaKey && !event.ctrlKey && !event.altKey && event.key.toLowerCase() === 'l') {
        event.preventDefault();
        void lockNow();
      }
      markActivity();
    }
    function lockSettingsChanged() {
      void refreshLock();
    }
    const clockTimer = setInterval(() => { clock = Date.now(); }, 1000);
    const lockTimer = setInterval(() => {
      if (lockState?.locked) void refreshLock();
    }, 5000);
    window.addEventListener('keydown', onKeydown);
    window.addEventListener('pointerdown', activity);
    window.addEventListener('wheel', activity, { passive: true });
    window.addEventListener('fernruf-applock-changed', lockSettingsChanged);
    function stop() { monitor?.stop(); monitor = undefined; }
    function pageHide(event: PageTransitionEvent) { if (!event.persisted) stop(); }
    window.addEventListener('pagehide', pageHide);
    return () => {
      disposed = true;
      unlistenLock?.();
      window.removeEventListener('pagehide', pageHide);
      window.removeEventListener('keydown', onKeydown);
      window.removeEventListener('pointerdown', activity);
      window.removeEventListener('wheel', activity);
      window.removeEventListener('fernruf-applock-changed', lockSettingsChanged);
      clearInterval(clockTimer);
      clearInterval(lockTimer);
      stop();
    };
  });

  function configureMonitor() {
    monitor?.configure(servers.filter(h => enabled.has(h) && !locked.has(h)), prefs.interval);
  }

  function save(token = stateToken, base = syncBase) {
    try {
      localStorage.setItem(settingsKey, JSON.stringify({ ...prefs, syncToken: token, syncBase: base }));
      stateToken = token;
      syncBase = base;
      storageError = '';
      return true;
    } catch { storageError = 'Не удалось сохранить настройки мониторинга'; return false; }
  }

  function setIntervalSeconds(value: number) {
    if (!intervals.includes(value as Interval)) return;
    prefs.interval = value as Interval;
    save();
    configureMonitor();
  }

  function toggleMonitoring(host: string) {
    const disable = enabled.has(host);
    prefs.enabled = disable ? prefs.enabled.filter(h => h !== host) : [...prefs.enabled, host];
    save();
    if (disable) {
      try { localStorage.removeItem(sampleKey(host)); }
      catch { storageError = 'Не удалось удалить сохранённые метрики'; }
    }
    configureMonitor();
  }

  function setLocked(host: string, paused: boolean) {
    if (locked.has(host) === paused) return;
    prefs.locked = paused ? [...prefs.locked, host] : prefs.locked.filter(h => h !== host);
    save();
    configureMonitor();
  }

  function toggleTheme() {
    light = !light;
    localStorage.setItem('theme', light ? 'light' : 'dark');
  }

  type SyncedState = {
    profiles: { alias: string; group?: string }[];
    groups: { id: string; name: string }[];
    settings: Record<string, unknown>;
  };

  function applySynced(state: SyncedState, token: string | null, recovering = false, choice?: Choice) {
    const aliases = [...new Set(state.profiles.map(p => p.alias)
      .filter(name => /^[a-zA-Z0-9_.][a-zA-Z0-9_.-]*$/.test(name)))];
    const localAliases = new Set(discoveredHosts);
    const known = new Set(aliases);
    const current: View = { manual: [...prefs.manual], enabled: [...prefs.enabled],
      interval: prefs.interval, theme: light ? 'light' : 'dark' };
    const { theme, monitor_interval, monitor_enabled } = state.settings;
    const saved: View = {
      manual: aliases.filter(name => !localAliases.has(name)),
      enabled: Array.isArray(monitor_enabled) ? monitor_enabled.filter((n): n is string => typeof n === 'string' && known.has(n)) : current.enabled,
      interval: intervals.includes(monitor_interval as Interval) ? Number(monitor_interval) : current.interval,
      theme: theme === 'light' || theme === 'dark' ? theme : current.theme
    };
    const view = recovering ? replay(syncBase, current, saved, choice) : saved;
    if (!view) return false;
    localStorage.setItem('theme', view.theme);
    light = view.theme === 'light';
    prefs.manual = view.manual;
    prefs.interval = view.interval as Interval;
    servers = [...new Set([...discoveredHosts, ...prefs.manual])];
    const available = new Set(servers);
    prefs.enabled = view.enabled.filter(n => available.has(n));
    if (!servers.includes(selected)) {
      selected = servers[0] ?? '';
      if (!selected) { historyVisible = false; terminalVisible = false; sftpHost = ''; }
    }
    if (!save(token, saved)) throw Error(storageError);
    configureMonitor();
    return true;
  }

  function applyImport(result: { profiles: { alias: string; group?: string }[]; settings: Record<string, unknown> }) {
    const imported = result.profiles.map(profile => profile.alias)
      .filter(name => /^[a-zA-Z0-9_.][a-zA-Z0-9_.-]*$/.test(name));
    const manual = new Set(prefs.manual);
    for (const name of imported) {
      if (!discoveredHosts.includes(name)) manual.add(name);
    }
    prefs.manual = [...manual];
    servers = [...new Set([...discoveredHosts, ...prefs.manual])];
    const { theme, monitor_interval, monitor_enabled } = result.settings;
    if (theme === 'light' || theme === 'dark') {
      light = theme === 'light';
      localStorage.setItem('theme', theme);
    }
    if (intervals.includes(monitor_interval as Interval)) prefs.interval = monitor_interval as Interval;
    if (Array.isArray(monitor_enabled)) {
      const available = new Set(servers);
      prefs.enabled = monitor_enabled.filter((name): name is string => typeof name === 'string' && available.has(name));
    }
    if (!servers.includes(selected)) selected = servers[0] ?? '';
    save();
    configureMonitor();
  }

  function openSettings() {
    applyPanel(enterSettings(panel()));
  }

  function applyLock(next: LockStatus) {
    lockState = next;
    lockSyncAt = Date.now();
  }

  async function refreshLock() {
    try {
      applyLock(await invoke<LockStatus>('applock_status'));
    } catch (e) {
      storageError = String(e);
    }
  }

  async function unlockWithPin() {
    unlockError = '';
    if (!validPin(unlockPin)) {
      unlockError = 'PIN должен состоять из 6 цифр';
      return;
    }
    unlocking = true;
    try {
      applyLock(await invoke<LockStatus>('applock_unlock', { pin: unlockPin }));
      unlockPin = '';
      if (!discovered) void importServers();
    } catch (e) {
      unlockError = String(e);
      await refreshLock();
    } finally {
      unlocking = false;
    }
  }

  async function unlockWithBiometric() {
    unlockError = '';
    biometricBusy = true;
    try {
      applyLock(await invoke<LockStatus>('applock_biometric_unlock'));
      unlockPin = '';
      if (!discovered) void importServers();
    } catch (e) {
      unlockError = String(e);
      await refreshLock();
    } finally {
      biometricBusy = false;
    }
  }

  async function lockNow() {
    if (!lockState?.configured) return;
    try {
      applyLock(await invoke<LockStatus>('applock_lock'));
      unlockPin = '';
      unlockError = '';
    } catch (e) {
      storageError = String(e);
    }
  }

  function markActivity() {
    if (lockState?.locked) return;
    const now = Date.now();
    if (now - lastTouch < 5000) return;
    lastTouch = now;
    void invoke('applock_touch').catch(() => {});
  }

  function addServer() {
    const name = alias.trim();
    if (!/^[a-zA-Z0-9_.][a-zA-Z0-9_.-]*$/.test(name)) return;
    if (!prefs.manual.includes(name)) { prefs.manual.push(name); save(); }
    if (!servers.includes(name)) servers = [...servers, name];
    selected = name;
    settingsVisible = false;
    alias = '';
    configureMonitor();
  }

  function chooseKey(host: string) {
    monitor?.request(host, async () => {
      const previous = info(host);
      states.set(host, { ...previous, busy: true });
      try {
        const choices = await invoke<string[]>('ssh_unlock_keys', { host });
        if (!monitor) return;
        keys = choices;
        key = choices[0];
        keyHost = host;
        states.set(host, previous);
      } catch (e) {
        if (monitor) states.set(host, { ...previous, message: String(e) });
      }
    });
  }

  function unlockKey(host: string) {
    const identity = key;
    monitor?.request(host, async () => {
      states.set(host, { ...info(host), busy: true });
      keyHost = '';
      await invoke('ssh_unlock', { host, key: identity });
      if (!monitor) return;
      setLocked(host, false);
      states.set(host, { ...info(host), state: 'ok', busy: false, message: undefined });
      await collect(host);
    });
  }

  async function collect(host: string) {
    let metrics: Metrics;
    try {
      metrics = await invoke<Metrics>('ssh_metrics', { host, interval: prefs.interval });
    } finally {
      if (monitor && historyVisible && selected === host) historyRevision++;
    }
    if (!monitor) return;
    const sample = { metrics, updated: Date.now() };
    states.set(host, { state: 'ok', ...sample });
    if (enabled.has(host)) {
      try { localStorage.setItem(sampleKey(host), JSON.stringify(sample)); }
      catch { storageError = 'Не удалось сохранить последние метрики'; }
    }
    setLocked(host, false);
  }

  function refresh(host: string) {
    monitor?.request(host, () => collect(host));
  }

  function check(host: string) {
    monitor?.request(host, async () => {
      states.set(host, { ...info(host), busy: true });
      await invoke<string>('ssh_probe', { host, metrics: false });
      if (!monitor) return;
      states.set(host, { ...info(host), state: 'ok', busy: false, message: undefined });
      if (locked.has(host)) {
        setLocked(host, false);
        if (enabled.has(host)) await collect(host);
      }
    });
  }

  function panel(): Panel {
    return { selected, settings: settingsVisible, terminal: terminalVisible, history: historyVisible, sftp: sftpHost, session: sessionHost };
  }

  function applyPanel(next: Panel) {
    selected = next.selected;
    settingsVisible = next.settings;
    terminalVisible = next.terminal;
    historyVisible = next.history;
    sftpHost = next.sftp;
    sessionHost = next.session;
    keyHost = '';
  }

  // Одна точка выбора сервера (Issue #3): левая панель, карточки и кнопки
  // терминала/истории/SFTP ведут сюда, поэтому правая панель всегда отражает
  // выбранный сервер — как до, так и после разблокировки App Lock.
  const paneView = { terminal: 'terminal', history: 'history', sftp: 'sftp' } as const satisfies Record<string, PaneView>;
  function choose(host: string, mode: PaneView = 'dashboard') {
    applyPanel(selectServer(panel(), host, servers, mode));
    void revealCard(host);
  }

  // Выбранная карточка прокручивается в видимую область Dashboard (Issue #3):
  // пользователь не должен искать выбранный сервер вручную.
  async function revealCard(host: string) {
    await tick();
    cardsElement
      ?.querySelector<HTMLElement>(`article[data-host="${CSS.escape(host)}"]`)
      ?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
  }

  function uptime(seconds: number) {
    const days = Math.floor(seconds / 86400);
    const hours = Math.floor(seconds % 86400 / 3600);
    return `${days}d ${hours}h`;
  }
</script>

<div class="app" class:light class:collapsed inert={!!lockState?.locked}>
  <aside>
    <div class="brand">
      {#if !collapsed}<strong>Fernruf</strong>{/if}
      <button onclick={() => collapsed = !collapsed}
        aria-label="Toggle sidebar">
        {collapsed ? '»' : '«'}
      </button>
    </div>

    <button class="nav active"
      onclick={() => applyPanel(closeView(panel()))}>
      {collapsed ? '▦' : '▦  Dashboard'}
    </button>

    {#if !collapsed}
      <p class="label">SERVERS · {servers.length}</p>
      <input placeholder="Поиск серверов" bind:value={query} />

      <div class="hosts">
        {#each filtered as host (host)}
          <button class:selected={selected === host}
            onclick={() => choose(host)}>
            <i class:ok={info(host).state === 'ok'}
               class:locked={info(host).state === 'locked'} class:failed={info(host).state === 'offline'}></i>
            {host}
          </button>
        {/each}
      </div>

      <input placeholder="SSH-алиас" bind:value={alias} />
      <button onclick={addServer}>+ Добавить</button>
      <button disabled={importing || terminalVisible}
        onclick={importServers}>Обновить список</button>
      {#if importError}
        <small>{importError}</small>
      {/if}
    {/if}

    {#if storageError}<small role="alert">{storageError}</small>{/if}
    <div class="bottom">
      {#if lockState?.configured}
        <button disabled={!!lockState?.locked} onclick={lockNow}>
          {collapsed ? '🔒' : '🔒 Заблокировать'}
        </button>
      {/if}
      <button class:active={settingsVisible} onclick={openSettings}>
        {collapsed ? '⚙' : '⚙ Настройки'}
      </button>
      <button onclick={toggleTheme} aria-label="Toggle theme">
        {collapsed ? '◐' : light ? '◐ Тёмная тема' : '◐ Светлая тема'}
      </button>
    </div>
  </aside>

  <main>
    <header>
      <div>
        <h1>{settingsVisible ? 'Настройки' : sftpHost ? 'SFTP' : terminalVisible ? sessionHost : historyVisible ? 'История' : selected || 'Dashboard'}</h1>
        <small>
          {settingsVisible ? 'Синхронизация между устройствами' : sftpHost || (terminalVisible ? (selected === sessionHost ? 'Interactive SSH session' : `SSH-сессия · ${sessionHost} · выбран ${selected}`) : historyVisible ? selected : selected ? 'Infrastructure · выбранный сервер' : 'Infrastructure')}
        </small>
      </div>

      {#if settingsVisible}
        <button disabled={settingsBusy} onclick={() => applyPanel(closeView(panel()))}>Dashboard</button>
      {:else if sftpHost}
        <button onclick={() => applyPanel(closeView(panel()))}>Dashboard</button>
      {:else if terminalVisible}
        <button onclick={() => refresh(selected)}>
          Мониторинг
        </button>
        <button onclick={() => applyPanel(closeView(panel()))}>
          Закрыть терминал
        </button>
      {:else if historyVisible && selected}
        <button onclick={() => applyPanel(closeView(panel()))}>Dashboard</button>
      {:else}
        <label class="interval">Интервал
          <select aria-label="Интервал автоматического мониторинга" value={prefs.interval}
            onchange={e => setIntervalSeconds(Number(e.currentTarget.value))}>
            {#each intervals as seconds}<option value={seconds}>{seconds} с</option>{/each}
          </select>
        </label>
        <button disabled={!selected || info(selected).busy}
          onclick={() => refresh(selected)}>
          ↻ {selected || 'Обновить'}
        </button>
      {/if}
    </header>

    {#if settingsVisible}
      <SettingsPanel {dashboard} apply={applySynced} {applyImport} bind:busy={settingsBusy} />
    {:else if sftpHost}
      {#key sftpHost}<SftpPanel host={sftpHost} />{/key}
    {:else if terminalVisible}
      <div class="terminal-area">
        {#if info(selected).metrics}
          {@const m = info(selected).metrics!}
          <div class="summary">
            CPU {m.cpu}% · RAM {m.ram}% · Disk {m.disk}%
          </div>
        {/if}

        {#key sessionHost}
          <TerminalPane host={sessionHost} locked={!!lockState?.locked} />
        {/key}
      </div>
    {:else if historyVisible && selected}
      <HistoryPanel host={selected} revision={historyRevision} warning={info(selected).metrics?.history_warning} />
    {:else}
      <div class="cards" bind:this={cardsElement}>
        {#each filtered as host (host)}
          {@const h = info(host)}

          <article class:chosen={selected === host} data-host={host}>
            <div class="card-title">
              <i class:ok={h.state === 'ok'}
                 class:locked={h.state === 'locked'} class:failed={h.state === 'offline'}></i>
              <button class="host-title" title={'История ' + host}
                onclick={() => choose(host, paneView.history)}>{host}</button>
              <span class="status">
                {h.state === 'ok' ? 'Online' :
                 h.state === 'locked' ? 'Locked' :
                 h.state === 'offline' ? 'Offline' : 'Unknown'}
              </span>
            </div>

            <small class="hostname" title={h.metrics?.hostname}>{h.metrics?.hostname ?? 'OpenSSH host'}</small>

            <div class="actions">
              <button onclick={() => choose(host, paneView.terminal)}>Terminal</button>
              <button disabled={h.busy} onclick={() => check(host)}>SSH</button>
              <button disabled={h.busy} onclick={() => refresh(host)}>↻ Metrics</button>
              <button onclick={() => choose(host, paneView.history)}>История</button>
              <button onclick={() => choose(host, paneView.sftp)}>SFTP</button>
            </div>
            <div class="monitor-controls">
              <label class="auto">
                <input type="checkbox" role="switch" checked={enabled.has(host)}
                  aria-label={`Автомониторинг ${host}`} onchange={() => toggleMonitoring(host)} />
                Авто
              </label>
              <button class="unlock" class:concealed={!locked.has(host)}
                disabled={!locked.has(host) || h.busy} onclick={() => chooseKey(host)}>Разблокировать</button>
            </div>
            {#if keyHost === host && locked.has(host)}
              <div class="actions">
                <select bind:value={key} aria-label="Локальный SSH-ключ">
                  {#each keys as path}<option value={path}>{path}</option>{/each}
                </select>
                <button disabled={h.busy} onclick={() => unlockKey(host)}>Добавить в локальный агент</button>
                <button onclick={() => keyHost = ''}>Отмена</button>
              </div>
            {/if}

            {#each [
              ['CPU', h.metrics?.cpu],
              ['RAM', h.metrics?.ram],
              ['DISK', h.metrics?.disk]
            ] as metric}
              <div class="metric">
                <small>{metric[0]}</small>
                <progress max="100"
                  value={Number(metric[1] ?? 0)}></progress>
                <span>
                  {metric[1] === undefined ? '—' : metric[1] + '%'}
                </span>
              </div>
            {/each}

            <div class="details">
              <p title={h.metrics?.os}>{h.metrics ? `${uptime(h.metrics.uptime)} · ${h.metrics.os}` : 'Метрики не получены'}</p>
              <p>{h.metrics ? `Load: ${h.metrics.load}` : ''}</p>
              <p>{h.updated ? `Обновлено ${new Date(h.updated).toLocaleString()}` : ''}</p>
              <p title={h.message} class:error={h.state === 'offline'} class:auth={h.state === 'locked'}>{h.message ?? ''}</p>
            </div>
          </article>
        {/each}
      </div>
    {/if}

    <footer>
      <span>OpenSSH · Local only</span>
      <span>{servers.length} hosts · {online} SSH OK</span>
    </footer>
  </main>
</div>

{#if lockState?.locked}
  <div class="lock-screen" class:light role="dialog" aria-modal="true" aria-label="Fernruf заблокирован">
    <div class="lock-card">
      <div class="lock-mark" aria-hidden="true">🔒</div>
      <h2>Fernruf заблокирован</h2>
      <p>Введите PIN{lockState.biometric && lockState.biometric_available ? ' или используйте Touch ID' : ''}.</p>
      {#if lockState.error}<p class="lock-error" role="alert">{lockState.error}</p>{/if}
      <form onsubmit={(event) => { event.preventDefault(); void unlockWithPin(); }}>
        <input type="password" inputmode="numeric" maxlength="6" autocomplete="off"
          aria-label="PIN" placeholder="6-значный PIN" bind:value={unlockPin}
          disabled={unlocking || retry > 0} />
        <button type="submit" disabled={unlocking || retry > 0 || !validPin(unlockPin)}>
          {unlocking ? 'Проверка…' : 'Разблокировать'}
        </button>
      </form>
      {#if retry > 0}<small role="status">Повторите через {retry} с</small>{/if}
      {#if lockState.biometric && lockState.biometric_available}
        <button class="biometric" disabled={biometricBusy || retry > 0} onclick={unlockWithBiometric}>
          {biometricBusy ? 'Ожидание Touch ID…' : 'Разблокировать через Touch ID'}
        </button>
      {/if}
      {#if unlockError}<p class="lock-error" role="alert">{unlockError}</p>{/if}
    </div>
  </div>
{/if}

<style>
  :global(body) {
    margin: 0;
    font-family: -apple-system, BlinkMacSystemFont, sans-serif;
  }

  .app {
    --bg: #191919;
    --panel: #232323;
    --surface: #2b2b2b;
    --line: #414141;
    --text: #e6e6e6;
    --muted: #9c9c9c;
    --accent: #85b99a;
    --error: #d78c8c;
    --track: #161616;
    --active: #e2e2e2;
    --active-text: #222;

    height: 100vh;
    display: flex;
    overflow: hidden;
    background: var(--bg);
    color: var(--text);
    font-size: 13px;
  }

  .app.light {
    --bg: #f4f4f4;
    --panel: #fff;
    --surface: #ececec;
    --line: #d8d8d8;
    --text: #242424;
    --muted: #686868;
    --accent: #43835c;
    --error: #a63e3e;
    --track: #ddd;
    --active: #333;
    --active-text: #fff;
  }

  aside {
    width: 220px;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    padding: 14px;
    gap: 8px;
    box-sizing: border-box;
    background: var(--panel);
    border-right: 1px solid var(--line);
  }

  .collapsed aside { width: 65px; padding: 10px; }

  .brand, header, .card-title, footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  .brand { margin: 4px 0 18px; }

  button, input, select {
    font: inherit;
    border: 1px solid var(--line);
    background: var(--surface);
    color: var(--text);
    border-radius: 9px;
    padding: 8px 12px;
    box-sizing: border-box;
    min-width: 0;
  }

  button { cursor: pointer; }
  button:hover { filter: brightness(1.13); }
  button:disabled { opacity: .5; cursor: default; }
  .nav { text-align: left; }
  .active { background: var(--active); color: var(--active-text); }
  .label { font-size: 10px; color: var(--muted); letter-spacing: 1px; }
  small { color: var(--muted); }

  .hosts {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }

  .hosts button {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    margin-bottom: 4px;
    border-color: transparent;
    background: transparent;
    text-align: left;
  }

  .hosts button.selected {
    background: var(--surface);
    border-color: var(--line);
  }

  .bottom { margin-top: auto; }
  .bottom button { width: 100%; }

  main {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    padding: 22px;
    box-sizing: border-box;
  }

  header { flex-shrink: 0; margin-bottom: 20px; }
  header > div { margin-right: auto; }
  h1 { font-size: 22px; margin: 0 0 5px; }

  .cards {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(290px, 100%), 1fr));
    align-content: start;
    gap: 16px;
  }

  article {
    padding: 20px;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 18px;
    min-width: 0;
  }

  article.chosen {
    border-color: var(--accent);
    box-shadow: 0 0 0 1px var(--accent);
  }
  article.chosen .status { color: var(--accent); font-weight: 600; }
  .card-title { justify-content: flex-start; margin-bottom: 7px; }
  .host-title { font-size:16px; font-weight:700; border:0; padding:0; background:transparent; text-align:left; }
  .status { margin-left: auto; color: var(--muted); font-size: 10px; }

  i {
    width: 8px;
    height: 8px;
    flex-shrink: 0;
    border-radius: 50%;
    background: #777;
  }

  i.ok { background: var(--accent); }
  i.failed { background: var(--error); }

  .actions { display: flex; gap: 7px; margin: 16px 0; }
  .actions button { border-radius: 20px; font-size: 11px; }

  .metric {
    display: grid;
    grid-template-columns: 35px 1fr 44px;
    align-items: center;
    gap: 12px;
    margin: 13px 0;
    font-size: 11px;
  }

  .metric span { text-align: right; }

  progress {
    appearance: none;
    width: 100%;
    height: 6px;
    border: 0;
    border-radius: 10px;
    overflow: hidden;
    background: var(--track);
  }

  progress::-webkit-progress-bar { background: var(--track); }
  progress::-webkit-progress-value {
    background: var(--accent);
    border-radius: 10px;
  }

  .details {
    color: var(--muted);
    font-size: 11px;
    margin-top: 20px;
    overflow-wrap: anywhere;
  }

  .error { color: var(--error); }
  .terminal-area {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }

  .summary { color: var(--muted); font-size: 12px; }

  footer {
    flex-shrink: 0;
    padding-top: 14px;
    color: var(--muted);
    font-size: 11px;
  }

  i.locked { background: #d5b66a; }

  .unlock {
    color: #d5b66a;
    border-color: #9c8248;
  }

  .auth { color: #d5b66a; }
  .light .auth, .light .unlock { color: #85621c; }
  .actions { flex-wrap: wrap; }
  .hostname, .host-title, .details p {
    display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .details { display: grid; grid-template-rows: repeat(4, 1.5em); }
  .details p { margin: 0; }
  .interval, .auto, .monitor-controls { display: flex; align-items: center; gap: 6px; }
  .interval, .auto { color: var(--muted); font-size: 11px; }
  .interval select, .monitor-controls button { font-size: 11px; padding: 4px 8px; border-radius: 12px; }
  .monitor-controls { justify-content: space-between; }
  .concealed { visibility: hidden; }
  .auto { cursor: pointer; }
  .auto input {
    appearance: none; width: 26px; height: 16px; padding: 2px; margin: 0;
    border-radius: 12px; background: var(--track); cursor: pointer;
  }
  .auto input::before {
    content: ''; display: block; width: 10px; height: 10px;
    border-radius: 50%; background: var(--muted);
  }
  .auto input:checked { background: var(--accent); }
  .auto input:checked::before { transform: translateX(10px); background: var(--panel); }

  .lock-screen {
    --bg: #191919;
    --panel: #232323;
    --surface: #2b2b2b;
    --line: #414141;
    --text: #e6e6e6;
    --muted: #9c9c9c;
    --accent: #85b99a;
    --error: #d78c8c;
    position: fixed;
    inset: 0;
    z-index: 1000;
    display: grid;
    place-items: center;
    padding: 24px;
    box-sizing: border-box;
    background: var(--bg);
    color: var(--text);
  }
  .lock-screen.light {
    --bg: #f4f4f4;
    --panel: #fff;
    --surface: #ececec;
    --line: #d8d8d8;
    --text: #242424;
    --muted: #686868;
    --accent: #43835c;
    --error: #a63e3e;
  }
  .lock-card {
    width: min(380px, 100%);
    padding: 32px;
    box-sizing: border-box;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 20px;
    text-align: center;
  }
  .lock-mark { font-size: 34px; margin-bottom: 10px; }
  .lock-card h2 { margin: 0 0 8px; font-size: 20px; }
  .lock-card p { color: var(--muted); font-size: 12px; line-height: 1.5; }
  .lock-card form { display: flex; gap: 8px; margin: 18px 0 10px; }
  .lock-card input, .lock-card button {
    font: inherit;
    border: 1px solid var(--line);
    background: var(--surface);
    color: var(--text);
    border-radius: 11px;
    padding: 9px 12px;
    min-width: 0;
  }
  .lock-card input { flex: 1; letter-spacing: 4px; text-align: center; }
  .lock-card button { cursor: pointer; }
  .lock-card button:hover { filter: brightness(1.13); }
  .lock-card button:disabled { opacity: .5; cursor: default; }
  .lock-card .biometric { width: 100%; margin-top: 6px; }
  .lock-card small { color: var(--muted); }
  .lock-error { color: var(--error) !important; margin: 10px 0 0; }
</style>
