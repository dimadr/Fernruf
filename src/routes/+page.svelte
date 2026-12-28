<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import HistoryPanel from '../lib/HistoryPanel.svelte';
  import { needsSyncRecovery, readView, replay, replayOrganisation, type Choice, type View } from '../lib/sync-view';
  import SettingsPanel from '../lib/SettingsPanel.svelte';
  import SftpPanel from '../lib/SftpPanel.svelte';
  import TerminalStage from '../lib/TerminalStage.svelte';
  import TerminalTabs from '../lib/TerminalTabs.svelte';
  import TerminalArea from '../lib/TerminalArea.svelte';
  import WorkspaceBar from '../lib/WorkspaceBar.svelte';
  import NewHostDialog from '../lib/NewHostDialog.svelte';
  import Fingerprint from '../lib/Fingerprint.svelte';
  import Sidebar from '../lib/Sidebar.svelte';
  import Dialog from '../lib/design/Dialog.svelte';
  import { Button } from '$lib/components/ui/button';
  import MoonIcon from '@lucide/svelte/icons/moon';
  import SunIcon from '@lucide/svelte/icons/sun';
  import { backend, failure as commandFailure, getLocale, t } from '../lib/i18n/index.svelte';
  import { confirmationRequest, endpointLabel, type HostConfirmation, type HostReport } from '../lib/ssh-tofu';
import { sshError, type SshErrorKind } from '../lib/ssh-error';
import { messages } from '../lib/i18n/messages';
  import { appearanceColorKey, normalizeHex } from '../lib/appearance';
  import { defaultLayout, layoutKey, monitorShown, readLayout, writeLayout, type TerminalLayout } from '../lib/terminal-layout';
  import { remainingDelay, staleLockStatus, validPin, type LockStatus } from '../lib/app-lock';
  import { closeView, openSettings as enterSettings, selectServer, type Panel, type View as PaneView } from '../lib/server-selection';
  import { activateTab, closeTab, customTitle, needsConfirmation, renameTab, setTabState, TAB_MAX, type Tab, type TabKind, type Tabs } from '../lib/terminal-tabs';
  import { activateWindow, canAddWindow, getPane, listPanes, MAX_WINDOWS, resizeSplit, selectPane, selectedPane,
    togglePaneMaximized, type PaneLayout } from '../lib/terminal-panes';
  import { activateWorkspace, closeWorkspacePane, createWorkspace, defaultWorkspaces, deleteWorkspace, findWorkspaceTab, getWorkspace,
    configuredWorkspaceTabs, mountedWorkspaceTabs, moveWorkspaceTab, openWorkspaceTab, readWorkspaces, renameWorkspace, startRestoredTab, stopWorkspaceTerminals,
    updateWorkspacePanes, updateWorkspaceTabs, workspaceSnapshot, workspacesKey, workspaceTabCount,
    type Workspaces, type WorkspaceSnapshot } from '../lib/workspaces';
  import { decideWorkspaces, pendingWorkspaces, readWorkspaceTransfers, receiveBackupWorkspaces, receiveSyncedWorkspaces,
    syncWorkspaceInput, writeWorkspaceStorage, type WorkspaceTransfers } from '../lib/workspace-transfer';
  import { checkRecordCount, checkOrganisationSize, emptyOrganisation, moveServer, organisationKey, readOrganisation, toggleFavourite,
    removeServer,
    type Organisation } from '../lib/organisation';
  import { search, type HostDetails } from '../lib/search';
  import { endDrag, readDrag, type Dragged } from '../lib/drag-payload';
  import type { TerminalGroup } from '../lib/Sidebar.svelte';

  import { DashboardMonitor, failure, intervals, readPreferences, readSample, restoreMonitoring, sampleKey, settingsKey,
    type HostState, type Interval, type Metrics } from '../lib/monitor';

  let servers = $state<string[]>([]);
  let selected = $state('');
  let query = $state('');
  let light = $state(false);
  let collapsed = $state(false);
  let terminalVisible = $state(false);
  let sftpHost = $state('');
  // Рабочая область: пропорции мониторинга и терминала, развёрнутый терминал.
  let layout = $state<TerminalLayout>(defaultLayout());
  let appearanceColor = $state<string | null>(null);
  let newHostOpen = $state(false);
  // TOFU: подтверждение ключа хоста до первой SSH-сессии (неизвестный или изменившийся ключ).
  type TabLaunch = { workspaceId: number; tabId?: number; lockEpoch: number };
  let hostKeyPrompt = $state<{ alias: string; confirmation: HostConfirmation; launch: TabLaunch } | null>(null);
  let hostKeyChanged = $state<string | null>(null);
  // Ошибка подключения к серверу: показывается в диалоге и закрывается, а не строкой в Sidebar.
  let connectionError = $state<{ host: string; kind: SshErrorKind | null; detail: string; text: string } | null>(null);
  let hostKeyBusy = $state(false);
  let openingSsh = $state(false);
  let openingLocal = $state(false);
  let lockEpoch = 0;
  // Имя системной оболочки для заголовков локальных терминалов.
  let shell = '';
  // Алиас, который станет выбранным после перечитывания SSH config.
  let selectAfterImport = '';
  let workspaces = $state.raw<Workspaces>(defaultWorkspaces());
  let workspaceTransfers = $state.raw<WorkspaceTransfers>({});
  let workspacesLoaded = $state(false);
  let workspaceStorageError = $state(false);
  let movingTabId = $state<number | null>(null);
  // Message shown when a terminal cannot be added or moved (a full workspace, a legacy layout).
  let windowLimit = $state('');
  let dragOverWorkspace = $state(false);
  let org = $state<Organisation>(emptyOrganisation());
  let hostDetails = $state<Record<string, HostDetails>>({});
  let closingTab = $state<number | null>(null);
  let closingPane = $state<{ workspaceId: number; paneId: number; tabId: number } | null>(null);
  let cardsElement: HTMLDivElement | undefined = $state();
  let historyVisible = $state(false);
  let settingsVisible = $state(false);
  let settingsBusy = $state(false);
  let stateToken = $state<string | null>(null);
  let localSettingsReady = $state(false);
  let recoverOnImport = true;
  let syncBase = $state.raw<View>();
  let historyRevision = $state(0);
  let keyHost = $state('');
  let keys = $state<string[]>([]);
  let key = $state('');
  let importing = $state(false);
  let discovered = $state(false);
  let discoveryGeneration = 0;
  let detailsGeneration = 0;
  let configRevision: string | undefined;
  let importError = $state('');
  let prefs = $state(readPreferences(null));
  let storageError = $state('');
  let lockState = $state<LockStatus | null>(null);
  let lockStatusError = $state('');
  let retryLockStatus = $state<() => void>(() => {});
  let unlockPin = $state('');
  let unlockError = $state('');
  let unlocking = $state(false);
  let keychainBusy = $state(false);
  let biometricBusy = $state(false);
  let clock = $state(Date.now());
  let lockSyncAt = $state(Date.now());
  let lastTouch = 0;
  let retry = $derived(lockState?.locked
    ? remainingDelay(lockState.retry_after_secs, (clock - lockSyncAt) / 1000)
    : 0);
  let enabled = $derived(new Set(prefs.enabled));
  let locked = $derived(new Set(prefs.locked));
  let paused = $derived(new Set(prefs.paused));
  let monitor: DashboardMonitor | undefined;
  const states = new SvelteMap<string, HostState>();
  const visibleWorkspaces = $derived(configuredWorkspaceTabs(workspaces, servers));
  const workspace = $derived(getWorkspace(visibleWorkspaces, workspaces.activeId) ?? visibleWorkspaces.items[0]);
  const tabs = $derived(workspace.tabs);
  let tabList = $derived(tabs.order.map(id => tabs.byId[id]));
  let activeTab = $derived(tabs.active === null ? null : tabs.byId[tabs.active] ?? null);
  const panes = $derived(listPanes(workspace.panes.root));
  const hasTerminalArea = $derived(tabs.order.length > 0 || panes.length > 1);
  const canAddTerminal = $derived(canAddWindow(workspace.panes));
  // Every open session of every workspace, for the "Terminals" section of the sidebar.
  const terminalGroups = $derived<TerminalGroup[]>(visibleWorkspaces.items.map(item => ({
    id: item.id, name: item.name, current: item.id === workspace.id,
    tabs: item.tabs.order.map(id => item.tabs.byId[id])
  })).filter(group => group.tabs.length > 0));
  const mountedTabs = $derived(mountedWorkspaceTabs(workspaces));
  const movingTab = $derived(movingTabId === null ? undefined : findWorkspaceTab(workspaces, movingTabId));
  const pendingClose = $derived(findWorkspaceTab(workspaces, closingPane?.tabId ?? closingTab ?? 0)?.tab);
  const canUseTerminals = $derived(!!lockState && !lockState.locked);
  const savedWorkspaces = $derived(workspaceSnapshot(workspaces));
  const pending = $derived(pendingWorkspaces(workspaceTransfers));
  const canReplaceWorkspaces = $derived(canUseTerminals && workspacesLoaded && !mountedTabs.length
    && !openingSsh && !openingLocal && !hostKeyBusy && !hostKeyPrompt);
  let dashboard = $derived({
    ready: discovered && !importing && localSettingsReady,
    stateToken,
    hasOrganisationReceipt: syncBase?.receiptVersion === 2,
    workspaces: workspacesLoaded ? savedWorkspaces : undefined,
    syncWorkspaces: workspacesLoaded ? syncWorkspaceInput(savedWorkspaces, workspaceTransfers) : undefined,
    pendingWorkspaces: pending,
    canReplaceWorkspaces,
    discovered: servers,
    profiles: [...new Set([...servers, ...Object.keys(org.members), ...org.favourites])].map(alias => ({
      alias, group: Object.hasOwn(org.members, alias) ? org.members[alias] : null
    })),
    groups: org.groups.map(g => ({ id: g.id, name: g.name, ...(g.parentId ? { parent: g.parentId } : {}) })),
    favourites: [...org.favourites],
    settings: {
      theme: light ? 'light' : 'dark',
      monitor_interval: prefs.interval,
      monitor_enabled: [...prefs.enabled]
    }
  });
  // Терминал показан только в Dashboard-виде: настройки, SFTP и история его скрывают, сессии живут.
  let showTerminal = $derived(terminalVisible && hasTerminalArea && !settingsVisible && !sftpHost && !(historyVisible && selected));
  let monitorVisible = $derived(monitorShown(layout, enabled.size > 0));
  const tabTitle = (tab: NonNullable<typeof activeTab>) => customTitle(tab) ?? t('tabs.localTitle', { shell: tab.host });
  let heading = $derived(
    settingsVisible ? t('header.settings')
      : sftpHost ? 'SFTP'
      : showTerminal ? (activeTab ? tabTitle(activeTab) : t('panes.emptyTitle'))
      : historyVisible ? t('header.history')
      : selected || t('header.dashboard'));
  let headingHint = $derived(
    settingsVisible ? t('header.settingsHint')
      : sftpHost ? sftpHost
      : showTerminal && activeTab ? t('header.tabsCount', { host: activeTab.host, count: tabs.order.length })
      : historyVisible ? selected
      : selected ? t('header.selectedHint')
      : t('header.infrastructure'));

  // Search never changes the source data: it only narrows what is shown.
  let filtered = $derived(search(servers, hostDetails, org, query));

  let online = $derived(
    servers.filter(h => states.get(h)?.state === 'ok').length
  );

  function info(host: string): HostState {
    return states.get(host) ?? { state: locked.has(host) ? 'locked' : 'unknown' };
  }

  async function importServers(onlyChanges = false) {
    if (onlyChanges && importing) return;
    const generation = ++discoveryGeneration;
    if (!onlyChanges) importing = true;
    try {
      const { aliases: hosts, revision } = await invoke<{ aliases: string[]; revision: string }>('ssh_aliases');
      if (!monitor || generation !== discoveryGeneration) return;
      if (onlyChanges && discovered && revision === configRevision) return;
      importing = true;
      importError = '';
      if (configRevision !== undefined && configRevision !== revision) states.clear();
      configRevision = revision;
      servers = hosts;
      discovered = true;
      hostDetails = {};
      if (sftpHost && !hosts.includes(sftpHost)) sftpHost = '';
      // Effective host details feed search (address, user); failures leave search by alias only.
      const request = ++detailsGeneration;
      void invoke<HostDetails[]>('ssh_host_details', { aliases: [...servers] })
        .then(list => {
          if (!monitor || request !== detailsGeneration) return;
          hostDetails = Object.fromEntries(list.map(d => [d.alias, d]));
          // Записи только с паролем не опрашиваются: состояние и расписание обновляются сразу.
          for (const d of list) if (d.password) states.set(d.alias, passwordState(d.alias));
          configureMonitor();
        })
        .catch(() => {});
      if (recoverOnImport && localSettingsReady) {
        recoverOnImport = false;
        try {
          const saved = await invoke<{state_token: string | null; state: SyncedState}>('sync_status');
          if (monitor && generation === discoveryGeneration && needsSyncRecovery(saved.state_token, stateToken, syncBase?.receiptVersion === 2)) {
            if (!applySynced(saved.state, saved.state_token, true)) storageError = t('page.twoWindows');
          }
        } catch { /* Settings retries local recovery before it can submit another snapshot. */ }
      }
      if (generation !== discoveryGeneration) return;
      if (!servers.includes(selected)) {
        selected = servers[0] ?? '';
        if (!selected) historyVisible = false;
      }
      // Сервер, только что сохранённый в SSH config, сразу становится выбранным.
      if (selectAfterImport && servers.includes(selectAfterImport)) {
        selected = selectAfterImport;
        selectAfterImport = '';
      }
    } catch (e) {
      if (generation !== discoveryGeneration) return;
      discovered = false;
      configRevision = undefined;
      detailsGeneration++;
      servers = [];
      hostDetails = {};
      selected = '';
      sftpHost = '';
      importError = String(e);
    } finally {
      if (generation === discoveryGeneration) importing = false;
      configureMonitor();
    }
  }

  onMount(() => {
    try {
      const raw = localStorage.getItem(workspacesKey);
      workspaces = readWorkspaces(raw);
      workspaceTransfers = readWorkspaceTransfers(raw);
      terminalVisible = workspaces.items.some(item => item.tabs.order.length > 0) || hasTerminalArea;
      workspacesLoaded = true;
    } catch { workspaceStorageError = true; }
    try {
      const stored = localStorage.getItem(settingsKey);
      prefs = readPreferences(stored);
      const receipt = stored ? JSON.parse(stored) : null;
      stateToken = receipt?.syncToken ?? null;
      syncBase = readView(receipt?.syncBase);
      light = localStorage.getItem('theme') === 'light';
      const storedOrganisation = localStorage.getItem(organisationKey);
      org = readOrganisation(storedOrganisation);
      if (!storedOrganisation && syncBase) syncBase = { ...syncBase, receiptVersion: undefined };
      layout = readLayout(localStorage.getItem(layoutKey));
      appearanceColor = normalizeHex(localStorage.getItem(appearanceColorKey));
      localSettingsReady = true;
      for (const host of prefs.enabled) {
        const sample = readSample(localStorage.getItem(sampleKey(host)));
        if (sample) states.set(host, { ...info(host), ...sample });
      }
    } catch (e) { storageError = e instanceof Error && e.message === 'sync_record_limit'
      ? t('settings.syncRecordLimit') : t('page.storageUnavailable'); }
    monitor = new DashboardMonitor(collect, failed);
    let unlistenRetained: (() => void) | undefined;
    let unlistenLock: (() => void) | undefined;
    let disposed = false;
    let checking = false;
    retryLockStatus = () => {
      if (checking) return;
      checking = true;
      lockStatusError = '';
      void (async () => {
        try {
          if (!unlistenLock) {
            const unlisten = await listen<LockStatus>('applock-locked', ({ payload }) => {
              unlockPin = '';
              unlockError = '';
              applyLock(payload);
            });
            if (disposed) { unlisten(); return; }
            unlistenLock = unlisten;
            const retained = await listen('linux-original-retained', () => {
              storageError = t('app.originalRetained');
            });
            if (disposed) { retained(); return; }
            unlistenRetained = retained;
          }
          const status = await invoke<LockStatus>('applock_status', { startupLocale: getLocale() });
          if (disposed) return;
          applyLock(status);
          if (lockState && !lockState.locked && !discovered) void importServers();
        } catch (e) {
          if (!disposed) lockStatusError = String(e);
        } finally {
          checking = false;
        }
      })();
    };
    retryLockStatus();
    function activity() {
      markActivity();
    }
    const isLinuxPlatform = typeof navigator !== 'undefined' && /linux/i.test(navigator.platform || navigator.userAgent || '');
    function onKeydown(event: KeyboardEvent) {
      const key = event.key.toLowerCase();
      const target = event.target instanceof Element ? event.target : null;
      const typing = target?.closest('input, textarea, select, [contenteditable="true"], .xterm') != null;
      const lockCombo = isLinuxPlatform
        ? event.ctrlKey && event.shiftKey && !event.metaKey && !event.altKey && !typing
        : event.metaKey && !event.ctrlKey && !event.altKey;
      if (lockCombo && key === 'l') {
        event.preventDefault();
        void lockNow();
      }
      markActivity();
    }
    function lockSettingsChanged() {
      void refreshLock();
    }
    const clockTimer = setInterval(() => { clock = Date.now(); }, 1000);
    const configTimer = setInterval(() => {
      if (monitor && canUseTerminals && document.visibilityState === 'visible') void importServers(true);
    }, 10_000);
    const lockTimer = setInterval(() => {
      if (lockState?.locked || (isLinuxPlatform && lockState?.configured)) void refreshLock();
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
      unlistenRetained?.();
      window.removeEventListener('pagehide', pageHide);
      window.removeEventListener('keydown', onKeydown);
      window.removeEventListener('pointerdown', activity);
      window.removeEventListener('wheel', activity);
      window.removeEventListener('fernruf-applock-changed', lockSettingsChanged);
      clearInterval(clockTimer);
      clearInterval(configTimer);
      clearInterval(lockTimer);
      stop();
    };
  });

  function configureMonitor() {
    monitor?.configure(servers.filter(h => enabled.has(h) && !locked.has(h) && !paused.has(h) && !passwordOnly(h)), prefs.interval);
  }

  // Запись только с паролем (`PreferredAuthentications` без ключей) не проверяется в фоне:
  // OpenSSH пришлось бы запросить пароль. Мониторинг и SFTP явно говорят об этом, а не
  // показывают отказ аутентификации и не повторяют попытки.
  const passwordOnly = (host: string): boolean => !!hostDetails[host]?.password;
  const passwordState = (host: string): HostState => ({ ...info(host), state: 'password', busy: false, message: undefined, reason: undefined });

  function failed(host: string, error: unknown) {
    const next = passwordOnly(host) ? passwordState(host) : failure(info(host), error);
    states.set(host, next);
    if (next.state === 'locked') setLocked(host, true);
  }

  // Причина ошибки подключения — по коду Rust; ошибка другого рода показывается готовым текстом.
  function connectionFailed(host: string, error: unknown) {
    const cause = sshError(error);
    connectionError = cause
      ? { host, kind: cause.kind, detail: cause.detail, text: '' }
      : { host, kind: null, detail: '', text: commandFailure(error) };
  }

  function saveOrganisation(next: Organisation | null): boolean {
    if (!next || !localSettingsReady) return false;
    try {
      checkOrganisationSize(next);
      localStorage.setItem(organisationKey, JSON.stringify(next));
      org = next;
      return true;
    } catch (e) {
      storageError = e instanceof Error && e.message === 'sync_record_limit' ? t('settings.syncRecordLimit') : t('page.saveOrganisation');
      return false;
    }
  }

  function syncedOrganisation(state: SyncedState): Organisation {
    // Groups and favourites arrive from synchronisation as a complete set.
    const groups = (state.groups ?? []).flatMap(g => typeof g.id === 'string' && g.name ? [{ id: g.id, name: g.name, parentId: g.parent ?? null }] : []);
    const ids = new Set(groups.map(g => g.id));
    const members: Record<string, string> = {};
    for (const profile of state.profiles ?? []) {
      if (profile.group && ids.has(profile.group)) members[profile.alias] = profile.group;
    }
    return { groups, members, favourites: [...new Set(state.favourites ?? [])] };
  }

  function toggleFav(host: string) {
    saveOrganisation(toggleFavourite(org, host));
  }

  function save(token = stateToken, base = syncBase, nextPrefs = prefs) {
    if (!localSettingsReady) return false;
    try {
      localStorage.setItem(settingsKey, JSON.stringify({ ...nextPrefs, syncToken: token, syncBase: base }));
      prefs = nextPrefs;
      stateToken = token;
      syncBase = base;
      storageError = '';
      return true;
    } catch { storageError = t('page.saveMonitoring'); return false; }
  }

  function setIntervalSeconds(value: number) {
    if (!intervals.includes(value as Interval)) return;
    prefs.interval = value as Interval;
    save();
    configureMonitor();
  }

  function toggleMonitoring(host: string) {
    prefs.paused = prefs.paused?.filter(h => h !== host);
    const disable = enabled.has(host);
    prefs.enabled = disable ? prefs.enabled.filter(h => h !== host) : [...prefs.enabled, host];
    save();
    if (disable) {
      try { localStorage.removeItem(sampleKey(host)); }
      catch { storageError = t('page.removeSample'); }
    }
    configureMonitor();
  }

  function resumeMonitoring(host: string) {
    prefs.paused = prefs.paused?.filter(h => h !== host);
    save();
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

  // Единая тема: класс .dark на <html> переключает семантические токены из src/app.css;
  // старые имена интерфейса наследуются через алиасы оттуда же.
  $effect(() => {
    document.documentElement.classList.toggle('dark', !light);
  });

  type SyncedState = {
    profiles: { alias: string; group?: string }[];
    groups: { id: string; name: string; parent?: string | null }[];
    favourites?: string[];
    settings: Record<string, unknown>;
    workspaces?: WorkspaceSnapshot;
  };

  function syncView(): View {
    return { enabled: [...prefs.enabled], interval: prefs.interval, theme: light ? 'light' : 'dark',
      organisation: $state.snapshot(org), receiptVersion: 2 };
  }

  function applySynced(state: SyncedState, token: string | null, recovering = false, choice?: Choice,
    submitted?: WorkspaceSnapshot, exchangeBase?: View) {
    const known = new Set(servers);
    const current: View = { enabled: [...prefs.enabled],
      interval: prefs.interval, theme: light ? 'light' : 'dark' };
    const { theme, monitor_interval, monitor_enabled } = state.settings;
    checkRecordCount((state.profiles?.length ?? 0) + (state.groups?.length ?? 0) + (state.favourites?.length ?? 0)
      + Object.keys(state.settings).length + Number(!!state.workspaces));
    const incoming = syncedOrganisation(state);
    const saved: View = {
      organisation: incoming, receiptVersion: 2,
      enabled: Array.isArray(monitor_enabled) ? monitor_enabled.filter((n): n is string => typeof n === 'string' && known.has(n)) : current.enabled,
      interval: intervals.includes(monitor_interval as Interval) ? Number(monitor_interval) : current.interval,
      theme: theme === 'light' || theme === 'dark' ? theme : current.theme
    };
    const base = exchangeBase ?? syncBase;
    const view = recovering || exchangeBase ? replay(base, current, saved, choice) : saved;
    const localOrg = recovering ? readOrganisation(localStorage.getItem(organisationKey)) : org;
    const organisation = recovering || exchangeBase ? replayOrganisation(base?.receiptVersion === 2 ? base.organisation : undefined, localOrg, incoming, choice) : incoming;
    if (!view || !organisation) return false;
    checkOrganisationSize(organisation);
    stageSyncedWorkspaces(state.workspaces, submitted);
    const previouslyEnabled = new Set(servers.filter(host => enabled.has(host) && !paused.has(host)));
    localStorage.setItem('theme', view.theme);
    light = view.theme === 'light';
    const available = new Set(servers);
    const nextEnabled = view.enabled.filter(n => available.has(n));
    const nextPrefs = { ...prefs, interval: view.interval as Interval, enabled: nextEnabled,
      paused: restoreMonitoring(nextEnabled, previouslyEnabled) };
    if (!servers.includes(selected)) {
      selected = servers[0] ?? '';
      if (!selected) historyVisible = false;
    }
    if (!saveOrganisation(organisation) || !save(token, saved, nextPrefs)) throw Error(storageError);
    configureMonitor();
    return true;
  }

  function applyImport(result: { profiles: { alias: string; group?: string }[];
    groups?: { id?: string; name: string; parent?: string | null }[]; favourites?: string[];
    settings: Record<string, unknown>; workspaces?: WorkspaceSnapshot | null;
    written: string[]; keys_written: string[] }, completed: Set<string>) {
    const sections: { id: string; label: string; persist: () => void }[] = [];
    if (result.workspaces) sections.push({ id: 'workspaces', label: t('settings.importWorkspaces'), persist() {
      const transfers = receiveBackupWorkspaces(savedWorkspaces, workspaceTransfers, result.workspaces);
      if (transfers !== workspaceTransfers && !saveWorkspaceStorage(workspaces, transfers)) {
        throw Error(t('workspaces.storageError'));
      }
    } });
    if (result.groups?.length || result.favourites?.length || result.profiles.some(p => p.group)) {
      sections.push({ id: 'organisation', label: t('settings.importOrganisation'), persist() {
        const known = new Set(org.groups.map(g => g.id));
        const added = (result.groups ?? []).filter(g => g.id && g.name.trim() && !known.has(g.id));
        for (const group of added) known.add(group.id!);
        const groups = [...org.groups, ...added.map(g => ({
          id: g.id!, name: g.name.trim(), parentId: g.parent && known.has(g.parent) ? g.parent : null
        }))];
        const members = { ...org.members };
        for (const profile of result.profiles) {
          if (profile.group && known.has(profile.group)) members[profile.alias] = profile.group;
        }
        const merged = readOrganisation(JSON.stringify({
          groups, members, favourites: [...new Set([...org.favourites, ...(result.favourites ?? [])])]
        }));
        if (merged.groups.length !== groups.length) throw Error(t('page.saveOrganisation'));
        if (!saveOrganisation(merged)) throw Error(storageError);
      } });
    }
    const { theme, monitor_interval, monitor_enabled } = result.settings;
    if (theme === 'light' || theme === 'dark') sections.push({ id: 'theme', label: t('settings.importTheme'), persist() {
      localStorage.setItem('theme', theme);
      light = theme === 'light';
    } });
    const files = [...result.written, ...result.keys_written];
    sections.push({ id: 'monitor', label: t('settings.importMonitor'), persist() {
      const active = new Set(servers.filter(host => enabled.has(host) && !paused.has(host)));
      const next = { ...prefs };
      if (intervals.includes(monitor_interval as Interval)) next.interval = monitor_interval as Interval;
      if (Array.isArray(monitor_enabled)) {
        const available = new Set(servers);
        next.enabled = monitor_enabled.filter((name): name is string => typeof name === 'string' && available.has(name));
      }
      next.paused = restoreMonitoring(next.enabled, active, files.length > 0);
      if (!save(stateToken, syncBase, next)) throw Error(storageError);
      configureMonitor();
    } });
    for (const section of sections) {
      if (completed.has(section.id)) continue;
      try {
        section.persist();
        completed.add(section.id);
      } catch (e) {
        const reason = e instanceof Error ? e.message : String(e);
        const saved = [...files, ...sections.filter(s => completed.has(s.id)).map(s => s.label)];
        throw Error(t('settings.importPartial', {saved: saved.join(', ') || '—',
          pending: sections.filter(s => !completed.has(s.id)).map(s => s.label).join(', '),
          reason: reason === 'sync_record_limit' ? t('settings.syncRecordLimit') : reason}));
      }
    }
    if (files.length) void importServers();
  }

  function openSettings() {
    applyPanel(enterSettings(panel()));
  }

  function applyLock(next: LockStatus) {
    if (lockState && staleLockStatus(lockState, next)) return;
    if (next.lock_epoch > (lockState?.lock_epoch ?? 0)) {
      lockEpoch++;
      workspaces = stopWorkspaceTerminals(workspaces);
      newHostOpen = false;
      unlockPin = '';
      hostKeyPrompt = null;
      hostKeyChanged = null;
      connectionError = null;
      movingTabId = null;
      closingTab = null;
      closingPane = null;
      deletingHost = '';
      serverMenu = null;
    }
    lockState = next;
    if (next.locked && next.screen_ready !== undefined) {
      // Only acknowledge the epoch whose locked DOM has been committed.
      void tick().then(() => {
        if (lockState?.locked && lockState.lock_epoch === next.lock_epoch) {
          return invoke('applock_status', { renderedEpoch: next.lock_epoch });
        }
      }).catch(() => {});
    }
    lockSyncAt = Date.now();
  }

  async function refreshLock() {
    try {
      applyLock(await invoke<LockStatus>('applock_status'));
    } catch (e) {
      storageError = String(e);
    }
  }

  async function retryKeychain() {
    if (keychainBusy) return;
    keychainBusy = true;
    unlockError = '';
    try {
      applyLock(await invoke<LockStatus>('applock_status', { retryKeychain: true }));
      if (!lockState?.locked && !discovered) void importServers();
    } catch (e) {
      unlockError = String(e);
    } finally {
      keychainBusy = false;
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
      void importServers();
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
      void importServers();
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
    if (passwordOnly(host)) { failed(host, null); return; }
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
      catch { storageError = t('page.saveSample'); }
    }
    setLocked(host, false);
  }

  function refresh(host: string) {
    monitor?.request(host, () => collect(host));
  }

  function check(host: string) {
    monitor?.request(host, async () => {
      if (passwordOnly(host)) { failed(host, null); return; }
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
    return { selected, settings: settingsVisible, terminal: terminalVisible, history: historyVisible, sftp: sftpHost };
  }

  function applyPanel(next: Panel) {
    selected = next.selected;
    settingsVisible = next.settings;
    terminalVisible = next.terminal;
    historyVisible = next.history;
    sftpHost = next.sftp;
    keyHost = '';
  }

  // Одна точка выбора сервера (Issue #3): левая панель, карточки и кнопки
  // терминала/истории/SFTP ведут сюда, поэтому правая панель всегда отражает
  // выбранный сервер — как до, так и после разблокировки App Lock.
  const paneView = { terminal: 'terminal', history: 'history', sftp: 'sftp' } as const satisfies Record<string, PaneView>;
  function choose(host: string, mode: PaneView = 'dashboard') {
    applyPanel(selectServer(panel(), host, servers, mode));
    if (mode === 'terminal') openTerminal(host);
    else void revealCard(host);
  }

  // ---- Workspaces and terminal sessions -------------------------------------
  $effect(() => {
    if (!workspacesLoaded) return;
    try {
      localStorage.setItem(workspacesKey, writeWorkspaceStorage(workspaces, workspaceTransfers));
      workspaceStorageError = false;
    } catch { workspaceStorageError = true; }
  });

  function saveWorkspaceStorage(next: Workspaces, transfers: WorkspaceTransfers) {
    // Persist the applied layout and its receipt together before advancing the sync token.
    try {
      localStorage.setItem(workspacesKey, writeWorkspaceStorage(next, transfers));
    } catch {
      workspaceStorageError = true;
      return false;
    }
    workspaces = next;
    workspaceTransfers = transfers;
    workspacesLoaded = true;
    return true;
  }

  function stageSyncedWorkspaces(incoming?: WorkspaceSnapshot, submitted?: WorkspaceSnapshot) {
    const transfers = receiveSyncedWorkspaces(savedWorkspaces, workspaceTransfers, incoming, submitted);
    if (transfers !== workspaceTransfers && !saveWorkspaceStorage(workspaces, transfers)) {
      throw Error(t('workspaces.storageError'));
    }
  }

  function applyWorkspaceDecision(replace: boolean) {
    if (!canUseTerminals || (replace && !canReplaceWorkspaces)) return;
    const next = decideWorkspaces(workspaces, workspaceTransfers, replace);
    if (!next) return;
    if (!saveWorkspaceStorage(next.workspaces, next.transfers) || !replace) return;
    lockEpoch++;
    movingTabId = null;
    closingTab = null;
    closingPane = null;
    terminalVisible = hasTerminalArea;
  }

  // Reading another Mac's saved layout must not publish the disappearance of its tabs.
  // An explicit layout edit starts with the windows visible in the affected workspace.
  function layoutForEdit(...ids: number[]): Workspaces {
    if (!discovered || visibleWorkspaces === workspaces) return workspaces;
    return { ...workspaces, items: workspaces.items.map(item => ids.includes(item.id)
      ? getWorkspace(visibleWorkspaces, item.id)! : item) };
  }

  function showWorkspaceTerminal() {
    applyPanel({ ...closeView(panel()), terminal: hasTerminalArea });
  }

  function switchWorkspace(id: number) {
    const next = activateWorkspace(workspaces, id);
    if (next === workspaces) return;
    workspaces = next;
    showWorkspaceTerminal();
  }

  // ---- Drag-and-drop from the sidebar ---------------------------------------------
  // A click on a session in the sidebar shows it: its workspace opens and the session
  // becomes the active window. Nothing is started or reconnected.
  function showTerminalTab(tabId: number) {
    const found = findWorkspaceTab(workspaces, tabId);
    if (!found) return;
    if (found.workspace.id !== workspaces.activeId) switchWorkspace(found.workspace.id);
    selectTab(tabId);
  }

  // A session dropped on a workspace heading of the sidebar.
  function dropTerminalOn(tabId: number, workspaceId: number) {
    const found = findWorkspaceTab(workspaces, tabId);
    if (!found || !canUseTerminals) return;
    if (found.workspace.id === workspaceId) { showTerminalTab(tabId); return; }
    const layout = layoutForEdit(found.workspace.id, workspaceId);
    const next = moveWorkspaceTab(layout, tabId, workspaceId);
    if (next === layout) {
      // The destination is full or keeps an older layout: the session stays where it is.
      windowLimit = t('windows.moveRefused', { max: MAX_WINDOWS });
      return;
    }
    windowLimit = '';
    workspaces = next;
    if (workspaceId === workspaces.activeId) showWorkspaceTerminal();
  }

  // The workspace area accepts a server (a new SSH session) or a session of another
  // workspace (moved here). Anything else is left alone.
  function workspaceAccepts(event: DragEvent): boolean {
    const item = readDrag(event.dataTransfer);
    if (!item || !canUseTerminals) return false;
    dragOverWorkspace = true;
    return true;
  }

  function workspaceDrop(event: DragEvent) {
    event.preventDefault();
    dragOverWorkspace = false;
    const item = readDrag(event.dataTransfer);
    if (!item || !canUseTerminals) return;
    if (item.kind === 'server') {
      // Say why nothing happens before any network check runs: a full workspace, or one
      // that keeps an older layout, gets no new terminal, and nothing is closed for it.
      if (!canAddTerminal) { windowLimit = t('windows.limit', { max: MAX_WINDOWS }); return; }
      void openTerminal(item.alias);
      return;
    }
    const found = findWorkspaceTab(workspaces, item.tabId);
    if (!found) return;
    // A session of another workspace is moved here; one of this workspace is only shown.
    if (found.workspace.id !== workspaces.activeId) dropTerminalOn(item.tabId, workspace.id);
    else showTerminalTab(item.tabId);
  }

  function addWorkspace(name: string) {
    workspaces = createWorkspace(workspaces, name);
    showWorkspaceTerminal();
  }

  function removeWorkspace(id: number, confirmed: boolean) {
    const wasActive = workspaces.activeId === id;
    const next = deleteWorkspace(workspaces, id, confirmed);
    if (next === workspaces) return;
    workspaces = next;
    if (wasActive) showWorkspaceTerminal();
  }

  function moveTabToWorkspace(id: number, destination: number) {
    dropTerminalOn(id, destination);
    movingTabId = null;
    if (!hasTerminalArea) terminalVisible = false;
  }

  function changePanes(update: (layout: PaneLayout) => PaneLayout) {
    if (canUseTerminals) workspaces = updateWorkspacePanes(layoutForEdit(workspace.id), workspace.id, update);
  }

  // A top-row terminal becomes the active one: the two windows swap their tabs.
  function activatePane(windowId: number) {
    changePanes(layout => activateWindow(layout, windowId));
  }

  function dismissLimit() {
    windowLimit = '';
  }

  function requestClosePane() {
    if (!canUseTerminals) return;
    const pane = selectedPane(workspace.panes);
    if (activeTab && needsConfirmation(activeTab)) {
      closingPane = { workspaceId: workspace.id, paneId: pane.id, tabId: activeTab.id };
    } else {
      workspaces = closeWorkspacePane(layoutForEdit(workspace.id), workspace.id, pane.id);
    }
    if (!hasTerminalArea) terminalVisible = false;
  }

  function newTabLaunch(): TabLaunch {
    return { workspaceId: workspace.id, lockEpoch };
  }

  // Resolve a restored tab by its global ID, even if it moved during preflight.
  // A new connection stays in the workspace from which it was requested.
  function launchWorkspace(launch: TabLaunch) {
    if (!canUseTerminals || launch.lockEpoch !== lockEpoch) return;
    if (launch.tabId === undefined) return getWorkspace(workspaces, launch.workspaceId);
    const found = findWorkspaceTab(workspaces, launch.tabId);
    if (found?.tab.state === 'idle') return found.workspace;
  }

  function startTerminal(launch: TabLaunch, host: string, kind: TabKind) {
    const target = launchWorkspace(launch);
    if (!target) return;
    const layout = discovered && launch.tabId === undefined && workspaceTabCount(workspaces) >= TAB_MAX
      ? visibleWorkspaces : layoutForEdit(target.id);
    const next = launch.tabId === undefined
      ? openWorkspaceTab(layout, target.id, host, kind)
      : startRestoredTab(layout, launch.tabId, host);
    if (next === layout) {
      // A new terminal has nowhere to go: the workspace is full or keeps an older layout.
      // An existing session is never closed or replaced to make room.
      windowLimit = t('windows.limit', { max: MAX_WINDOWS });
      return;
    }
    windowLimit = '';
    workspaces = next;
    if (target.id === workspaces.activeId) showWorkspaceTerminal();
  }

  // The same TOFU path handles new SSH tabs and explicit launches of restored tabs.
  async function openTerminal(host: string, launch: TabLaunch = newTabLaunch()) {
    if (openingSsh || hostKeyBusy || hostKeyPrompt || hostKeyChanged || !launchWorkspace(launch)) return;
    if (!servers.includes(host)) {
      if (launch.tabId !== undefined) storageError = t('workspaces.hostUnavailable', { host });
      return;
    }
    if (launch.tabId === undefined && workspaceTabCount(visibleWorkspaces) >= TAB_MAX) {
      storageError = t('page.tabLimit', { max: TAB_MAX });
      return;
    }
    // At most four terminals per workspace; nothing is closed to make room for a new one.
    if (launch.tabId === undefined && !canAddWindow(getWorkspace(visibleWorkspaces, launch.workspaceId)!.panes)) {
      windowLimit = t('windows.limit', { max: MAX_WINDOWS });
      return;
    }
    openingSsh = true;
    let report: HostReport;
    try {
      report = await invoke<HostReport>('ssh_host_test', { alias: host, verifyOnly: true });
    } catch (e) {
      if (launchWorkspace(launch)) connectionFailed(host, e);
      return;
    } finally {
      openingSsh = false;
    }
    if (!launchWorkspace(launch) || !servers.includes(host)) return;
    if (report.status === 'hostkey' && report.confirmation) {
      hostKeyPrompt = { alias: host, confirmation: report.confirmation, launch };
      return;
    }
    if (report.status === 'changed') {
      hostKeyChanged = host;
      return;
    }
    if (report.status !== 'ok') {
      connectionFailed(host, { code: 'tofu_unverified', detail: report.detail ?? '' });
      return;
    }
    startTerminal(launch, host, 'ssh');
  }

  async function acceptHostKey() {
    const prompt = hostKeyPrompt;
    if (!prompt || hostKeyBusy) return;
    if (!launchWorkspace(prompt.launch) || !servers.includes(prompt.alias)) {
      hostKeyPrompt = null;
      return;
    }
    hostKeyBusy = true;
    try {
      await invoke('ssh_host_accept', confirmationRequest(prompt.confirmation));
      hostKeyPrompt = null;
      if (servers.includes(prompt.alias)) startTerminal(prompt.launch, prompt.alias, 'ssh');
    } catch (e) {
      hostKeyPrompt = null;
      connectionFailed(prompt.alias, e);
    } finally {
      hostKeyBusy = false;
    }
  }

  function updateTab(id: number, update: (tabs: Tabs) => Tabs) {
    const found = findWorkspaceTab(workspaces, id);
    if (found) workspaces = updateWorkspaceTabs(workspaces, found.workspace.id, update);
  }

  function tabState(id: number, state: 'connected' | 'exited', exitCode: number | null) {
    if (!canUseTerminals) return;
    updateTab(id, tabs => tabs.byId[id].state === 'idle' ? tabs : setTabState(tabs, id, state, exitCode));
  }

  function selectTab(id: number) {
    updateTab(id, tabs => activateTab(tabs, id));
    showWorkspaceTerminal();
  }

  function requestCloseTab(id: number) {
    const found = findWorkspaceTab(workspaces, id);
    if (!found) return;
    if (needsConfirmation(found.tab)) closingTab = id;
    else closeTabNow(id);
  }

  function closeTabNow(id: number) {
    closingTab = null;
    updateTab(id, tabs => closeTab(tabs, id));
    if (!hasTerminalArea) terminalVisible = false;
  }

  function cancelClose() {
    if (closingPane) { closingPane = null; return; }
    const id = closingTab;
    closingTab = null;
    if (id !== null) selectTab(id);
  }

  function confirmClose(id: number) {
    const target = closingPane;
    if (!target) { closeTabNow(id); return; }
    closingPane = null;
    const owner = getWorkspace(visibleWorkspaces, target.workspaceId);
    if (!canUseTerminals || !owner || getPane(owner.panes, target.paneId)?.tabId !== target.tabId) return;
    workspaces = closeWorkspacePane(layoutForEdit(owner.id), owner.id, target.paneId, true);
    if (!hasTerminalArea) terminalVisible = false;
  }

  // Local terminals use the current system shell even for restored descriptors.
  async function openLocalTerminal(launch: TabLaunch = newTabLaunch()) {
    if (openingLocal || !launchWorkspace(launch)) return;
    if (launch.tabId === undefined && !canAddTerminal) {
      windowLimit = t('windows.limit', { max: MAX_WINDOWS });
      return;
    }
    openingLocal = true;
    try {
      if (!shell) shell = await invoke<string>('terminal_shell');
      startTerminal(launch, shell, 'local');
    } catch (e) {
      if (launchWorkspace(launch)) storageError = backend(String(e));
    } finally {
      openingLocal = false;
    }
  }

  function resumeTab(id: number) {
    const found = findWorkspaceTab(workspaces, id);
    if (!found || found.tab.state !== 'idle') return;
    selectTab(id);
    const launch = { ...newTabLaunch(), tabId: id };
    if (found.tab.kind === 'local') void openLocalTerminal(launch);
    else void openTerminal(found.tab.host, launch);
  }

  function canResumeTab(tab: Tab) {
    return canUseTerminals && !(tab.kind === 'ssh' ? openingSsh || hostKeyBusy : openingLocal);
  }

  // ---- Рабочая область: мониторинг над терминалом ----------------------------
  function toggleMonitor() {
    // Развёрнутый терминал сначала возвращается к пропорциям пользователя.
    layout = { ...layout, size: 'split', monitor: !monitorVisible };
  }
  function toggleMaximize() {
    layout = { ...layout, size: layout.size === 'full' ? 'split' : 'full' };
  }
  function collapseTerminal() {
    applyPanel(closeView(panel()));
  }

  // Раскладка и цвет приложения — локальные настройки.
  $effect(() => {
    try { localStorage.setItem(layoutKey, writeLayout(layout)); } catch { /* Storage is optional. */ }
  });
  $effect(() => {
    const root = document.documentElement.style;
    if (appearanceColor) root.setProperty('--appearance-color', appearanceColor);
    else root.removeProperty('--appearance-color');
    try {
      if (appearanceColor) localStorage.setItem(appearanceColorKey, appearanceColor);
      else localStorage.removeItem(appearanceColorKey);
    } catch { /* Storage is optional. */ }
  });

  function setAppearanceColor(next: string | null) {
    appearanceColor = next;
  }

  // Запись сохранена в SSH config: список серверов перечитывается, новый алиас выбирается.
  // ---- Deleting a server -------------------------------------------------------------
  let deletingHost = $state('');

  function requestDeleteServer(host: string) {
    if (canUseTerminals) deletingHost = host;
  }
  // Right click on a server in the sidebar and on its card: one item, the same confirmation.
  let serverMenu = $state<{ host: string; x: number; y: number } | null>(null);
  function openServerMenu(event: MouseEvent, host: string) {
    event.preventDefault();
    event.stopPropagation();
    if (!canUseTerminals) return;
    serverMenu = { host, x: Math.min(event.clientX, window.innerWidth - 200), y: Math.min(event.clientY, window.innerHeight - 64) };
  }
  function closeServerMenu(event: PointerEvent) {
    if (!(event.target instanceof Element && event.target.closest('.fr-server-menu'))) serverMenu = null;
  }

  // Takes the Host block out of the SSH configuration (the backend keeps a copy of the previous
  // file), then forgets the alias in Fernruf's own lists.
  async function confirmDeleteServer() {
    const host = deletingHost;
    if (!host || !canUseTerminals) return;
    try {
      await invoke('ssh_host_remove', { alias: host });
    } catch (e) {
      const code = (e as { code?: unknown })?.code;
      storageError = code === 'alias_missing' ? t('card.deleteError.alias_missing', { host })
        : code === 'alias_shared' ? t('card.deleteError.alias_shared', { host })
        : code === 'alias_invalid' ? t('card.deleteError.alias_invalid', { host })
        : commandFailure(e);
      return;
    }
    deletingHost = '';
    prefs.enabled = prefs.enabled.filter(name => name !== host);
    prefs.paused = (prefs.paused ?? []).filter(name => name !== host);
    save();
    saveOrganisation(removeServer(org, host));
    states.delete(host);
    if (sftpHost === host) sftpHost = '';
    if (selected === host) {
      selected = servers.find(name => name !== host) ?? '';
      if (!selected) historyVisible = false;
    }
    await importServers();
    configureMonitor();
  }

  function refreshOnFocus() {
    if (monitor && canUseTerminals) void importServers();
  }

  function afterHostSaved(alias: string) {
    selectAfterImport = alias;
    void importServers();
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
    return { days: Math.floor(seconds / 86400), hours: Math.floor(seconds % 86400 / 3600) };
  }
</script>

<svelte:window onfocus={refreshOnFocus} ondragstartcapture={endDrag} ondragend={endDrag} ondrop={endDrag} onpointerdown={closeServerMenu}
    onkeydown={e => { if (e.key === 'Escape') serverMenu = null; }} onblur={() => { serverMenu = null; }} />

{#if lockState}
<div class="app" class:collapsed inert={lockState.locked}>
  <aside>
    <div class="brand">
      {#if !collapsed}<strong>Fernruf</strong>{/if}
      <Button type="button" variant="unstyled" class="fr-btn-workspace" onclick={() => collapsed = !collapsed}
        aria-label={t('nav.toggleSidebar')} title={t('nav.toggleSidebar')}>
        {collapsed ? '»' : '«'}
      </Button>
    </div>

    <Button type="button" variant="unstyled" class="fr-btn-workspace nav active"
      onclick={() => applyPanel(closeView(panel()))}>
      {collapsed ? '▦' : t('nav.dashboard')}
    </Button>

    {#if !collapsed}
      <input placeholder={t('nav.search')} bind:value={query} aria-label={t('nav.searchLabel')} />
      <Sidebar {servers} {org} {filtered} {selected} {collapsed} {query} {info} terminals={terminalGroups}
        selectedTabId={tabs.active} terminalDraggable={canUseTerminals && workspaces.items.length > 1}
        onShowTerminal={showTerminalTab} onDropTerminal={dropTerminalOn}
        onOrganisation={saveOrganisation} onSelect={host => choose(host)} onToggleFavourite={toggleFav} onContextMenu={openServerMenu} />

      <Button type="button" variant="unstyled" class="fr-btn-workspace" disabled={importing} onclick={() => void importServers()}>{t('sftp.refresh')}</Button>
      <Button type="button" variant="unstyled" class="fr-btn-workspace" onclick={() => { newHostOpen = true; }}>{t('nav.addHost')}</Button>
      {#if importError}
        <small>{backend(importError)}</small>
      {/if}
    {/if}

    {#if storageError}<small role="alert">{backend(storageError)}</small>{/if}
    <div class="bottom">
      {#if lockState?.configured}
        <Button type="button" variant="unstyled" class="fr-btn-workspace wide" disabled={!!lockState?.locked} onclick={lockNow}>
          {collapsed ? '🔒' : t('nav.lock')}
        </Button>
      {/if}
      <Button type="button" variant="unstyled" class={['fr-btn-workspace wide', { active: settingsVisible }]} onclick={openSettings}>
        {collapsed ? '⚙' : t('nav.settings')}
      </Button>
    </div>
  </aside>

  <main>
    <header>
      <div>
        <h1>{heading}</h1>
        <small>{headingHint}</small>
      </div>

      {#if settingsVisible}
        <Button type="button" variant="unstyled" class="fr-btn-workspace" disabled={settingsBusy} onclick={() => applyPanel(closeView(panel()))}>{t('header.dashboard')}</Button>
      {:else if sftpHost || (historyVisible && selected)}
        <Button type="button" variant="unstyled" class="fr-btn-workspace" onclick={() => applyPanel(closeView(panel()))}>{t('header.dashboard')}</Button>
      {:else if !showTerminal}
        <label class="interval">{t('header.interval')}
          <select aria-label={t('header.intervalLabel')} value={prefs.interval}
            onchange={e => setIntervalSeconds(Number(e.currentTarget.value))}>
            {#each intervals as seconds}<option value={seconds}>{t('header.seconds', { seconds })}</option>{/each}
          </select>
        </label>
        <Button type="button" variant="unstyled" class="fr-btn-workspace" disabled={!selected || info(selected).busy}
          onclick={() => refresh(selected)}>
          ↻ {selected || t('header.refresh')}
        </Button>
      {/if}
    </header>

    <!-- The theme switch: under the selected server's button, above the terminal block. -->
    <div class="theme-row">
      <Button type="button" variant="unstyled" class="fr-btn-workspace" onclick={toggleTheme} aria-label={t('nav.toggleTheme')} title={t('nav.toggleTheme')}>
        {#if light}<MoonIcon size="1em" />{:else}<SunIcon size="1em" />{/if}
      </Button>
    </div>

    <WorkspaceBar items={visibleWorkspaces.items} active={workspace} available={canUseTerminals}
      storageError={workspaceStorageError} moveSource={movingTab?.workspace.id}
      onSelect={switchWorkspace} onCreate={addWorkspace} onDelete={removeWorkspace}
      onRename={(id, name) => { workspaces = renameWorkspace(workspaces, id, name); }}
      onMove={destination => { if (movingTab) moveTabToWorkspace(movingTab.tab.id, destination); }}
      onCancelMove={() => { movingTabId = null; }} />

    {#key workspaces.activeId}
      <TerminalTabs tabs={tabList} activeId={tabs.active}
        canOpen={!!selected && canUseTerminals && !openingSsh && !hostKeyBusy}
        canOpenLocal={canUseTerminals && !openingLocal} canMove={canUseTerminals && workspaces.items.length > 1}
        onClose={requestCloseTab} onActivate={selectTab}
        onRename={(id, title) => updateTab(id, tabs => renameTab(tabs, id, title))}
        onOpen={() => void openTerminal(selected)} onOpenLocal={() => void openLocalTerminal()}
        onMove={id => { movingTabId = id; }} />
    {/key}

    <!-- Both halves stay mounted: navigation never unmounts a live terminal. -->
    <TerminalArea bind:layout monitoringActive={enabled.size > 0} {showTerminal}
      dragOver={dragOverWorkspace}
      onDragover={workspaceAccepts}
      onDragleave={() => { dragOverWorkspace = false; }}
      onDrop={workspaceDrop}>
      {#snippet monitor()}
        {#if settingsVisible}
          <SettingsPanel {syncView} locked={lockState?.locked ?? true} {dashboard} apply={applySynced} {applyImport} onWorkspaceDecision={applyWorkspaceDecision} bind:busy={settingsBusy}
            {appearanceColor} onColor={setAppearanceColor} />
        {:else if sftpHost}
          {#key sftpHost}<SftpPanel host={sftpHost} password={passwordOnly(sftpHost)} />{/key}
        {:else if historyVisible && selected}
          <HistoryPanel host={selected} revision={historyRevision} warning={info(selected).metrics?.history_warning} />
        {:else}
          <div class="cards" bind:this={cardsElement}>
            {#each filtered as host (host)}
              {@const h = info(host)}

              <!-- svelte-ignore a11y_no_static_element_interactions -->
              <article class:chosen={selected === host} data-host={host} oncontextmenu={e => openServerMenu(e, host)}>
                <div class="card-header">
                  <div class="card-title">
                    <i class:ok={h.state === 'ok'} class:locked={h.state === 'locked'}
                       class:failed={h.state === 'offline' || h.state === 'hostkey'}></i>
                    <Button type="button" variant="unstyled" class="fr-btn-workspace host-title" title={t('card.historyOf', { host })}
                      onclick={() => choose(host, paneView.history)}>{host}</Button>
                    <span class="status" title={h.state === 'password' ? t('card.passwordHint') : undefined}>
                      {h.state === 'ok' ? t('card.online') :
                        h.state === 'locked' ? t('card.locked') :
                        h.state === 'offline' ? t('card.offline') :
                        h.state === 'hostkey' ? t('card.hostkey') :
                        h.state === 'password' ? t('card.password') : t('card.unknown')}
                    </span>
                    <Button type="button" variant="unstyled" class={['fr-btn-workspace unlock', { concealed: !locked.has(host) }]}
                      disabled={!locked.has(host) || h.busy} onclick={() => chooseKey(host)}>{t('card.unlock')}</Button>
                  </div>

                  <div class="host-info">
                    <small class="hostname" title={hostDetails[host]?.hostname}>{hostDetails[host]?.hostname || t('card.opensshHost')}</small>
                    <label class="auto">
                      <input type="checkbox" role="switch" checked={enabled.has(host)}
                        aria-label={t('card.autoLabel', { host })} onchange={() => toggleMonitoring(host)} />
                      {t('card.auto')}
                    </label>
                  </div>
                </div>

                <div class="actions">
                  <Button type="button" variant="unstyled" class="fr-btn-workspace action" onclick={() => choose(host, paneView.terminal)}>{t('card.terminal')}</Button>
                  <Button type="button" variant="unstyled" class="fr-btn-workspace action" disabled={h.busy} onclick={() => check(host)}>{t('card.ssh')}</Button>
                  <Button type="button" variant="unstyled" class="fr-btn-workspace action" disabled={h.busy} onclick={() => refresh(host)}>{t('card.metrics')}</Button>
                  <Button type="button" variant="unstyled" class="fr-btn-workspace action" onclick={() => choose(host, paneView.history)}>{t('card.history')}</Button>
                  <Button type="button" variant="unstyled" class="fr-btn-workspace action" onclick={() => choose(host, paneView.sftp)}>{t('card.sftp')}</Button>
                  <Button type="button" variant="unstyled" class="fr-btn-workspace action" disabled={!canUseTerminals} onclick={() => requestDeleteServer(host)}>{t('card.delete')}</Button>
                </div>

                {#each [t('card.cpu'), t('card.ram'), t('card.disk')] as label, index (label)}
                  {@const value = index === 0 ? h.metrics?.cpu : index === 1 ? h.metrics?.ram : h.metrics?.disk}
                  <div class="metric">
                    <small>{label}</small>
                    <progress max="100"
                      value={Number(value ?? 0)}></progress>
                    <span>
                      {value === undefined ? '—' : value + '%'}
                    </span>
                  </div>
                {/each}

                <div class="monitor-controls">
                  {#if paused.has(host) && enabled.has(host)}
                    <Button type="button" variant="unstyled" class="fr-btn-workspace action"
                      onclick={() => resumeMonitoring(host)}>{t('card.resumeMonitoring')}</Button>
                  {/if}
                </div>
                {#if keyHost === host && locked.has(host)}
                  <div class="key-actions">
                    <select bind:value={key} aria-label={t('card.key')}>
                      {#each keys as path}<option value={path}>{path}</option>{/each}
                    </select>
                    <Button type="button" variant="unstyled" class="fr-btn-workspace action" disabled={h.busy} onclick={() => unlockKey(host)}>{t('card.addKey')}</Button>
                    <Button type="button" variant="unstyled" class="fr-btn-workspace action" onclick={() => keyHost = ''}>{t('app.cancel')}</Button>
                  </div>
                {/if}

                <div class="details">
                  <div class="sample">
                    <p title={h.metrics?.os}>{h.metrics ? `${t('card.uptime', uptime(h.metrics.uptime))} · ${h.metrics.os}` : t('card.noMetrics')}</p>
                    <p>{h.metrics ? t('card.load', { load: h.metrics.load }) : ''}</p>
                    <p>{h.updated ? t('card.updated', { when: new Date(h.updated).toLocaleString() }) : ''}</p>
                  </div>
                  {#if h.state !== 'password' && (h.reason || h.message)}
                    <p title={h.message} class:error={h.state === 'offline' || h.state === 'hostkey'} class:auth={h.state === 'locked'}>
                      {#if h.reason}{t(('sshError.' + h.reason) as keyof typeof messages)}
                      {:else if h.message}{backend(h.message)}{/if}
                    </p>
                  {/if}
                </div>
              </article>
            {/each}
          </div>
        {/if}
      {/snippet}

      {#snippet terminal()}
        {#if showTerminal}
          <div class="terminal-bar">
            <strong>{heading}</strong>
            {#if activeTab?.kind === 'ssh' && info(activeTab.host).metrics}
              {@const m = info(activeTab.host).metrics!}
              <span class="summary">{t('term.summary', { cpu: m.cpu, ram: m.ram, disk: m.disk })}</span>
            {/if}
            <span class="gap"></span>
            <Button type="button" variant="unstyled" class="fr-btn-workspace toolbar" aria-pressed={monitorVisible} title={monitorVisible ? t('term.hideMonitor') : t('term.showMonitor')}
              onclick={toggleMonitor}>{t('term.monitor')}</Button>
            <Button type="button" variant="unstyled" class="fr-btn-workspace toolbar" aria-pressed={layout.size === 'full'} title={layout.size === 'full' ? t('term.restore') : t('term.maximize')}
              onclick={toggleMaximize}>{layout.size === 'full' ? t('term.restore') : t('term.maximize')}</Button>
            <Button type="button" variant="unstyled" class="fr-btn-workspace toolbar" title={t('term.collapseHint')} onclick={collapseTerminal}>{t('term.collapse')}</Button>
          </div>
          <div class="pane-actions">
            {#if panes.length > 1}
              <Button variant="unstyled" class="fr-btn-workspace toolbar" disabled={!canUseTerminals}
                onclick={() => changePanes(togglePaneMaximized)}>
                {t(workspace.panes.maximized ? 'panes.restore' : 'panes.maximize')}
              </Button>
            {/if}
            <Button variant="unstyled" class="fr-btn-workspace toolbar" disabled={!canUseTerminals || !activeTab}
              onclick={requestClosePane}>{t('panes.close')}</Button>
          </div>
        {/if}

        <TerminalStage workspaceId={workspace.id} layout={workspace.panes} {tabs} mounted={mountedTabs}
          visible={showTerminal} locked={!!lockState?.locked} canResume={canResumeTab}
          onSelect={id => changePanes(layout => selectPane(layout, id))} onActivate={activatePane}
          onResize={(id, ratio) => changePanes(layout => resizeSplit(layout, id, ratio))}
          onResume={resumeTab} onState={tabState} />
      {/snippet}
    </TerminalArea>

    <footer>
      <span>{t('footer.tagline')}</span>
      <span>{t('footer.hosts', { hosts: servers.length, online })}</span>
    </footer>
  </main>

  {#if windowLimit}
    <p class="window-limit" role="status">{windowLimit}
      <Button type="button" variant="unstyled" class="fr-btn-workspace toolbar" onclick={dismissLimit}
        aria-label={t('app.cancel')}>{t('app.cancel')}</Button>
    </p>
  {/if}

  <!-- Диалоги живут внутри `.app`: наследуют переменные темы и читаемы в обеих темах. -->
  {#if serverMenu}
    <div class="fr-server-menu" style:left={`${serverMenu.x}px`} style:top={`${serverMenu.y}px`}>
      <Button type="button" variant="unstyled" class="fr-server-menu-item"
        onclick={() => { const host = serverMenu?.host ?? ''; serverMenu = null; if (host) requestDeleteServer(host); }}>{t('card.deleteServer')}</Button>
    </div>
  {/if}
  {#if deletingHost}
    <Dialog title={t('card.delete')} onClose={() => { deletingHost = ''; }}>
      <p class="strong">{t('card.deletePrompt', { host: deletingHost })}</p>
      {#if storageError}<p class="danger">{backend(storageError)}</p>{/if}
      {#snippet footer()}
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page" onclick={() => { deletingHost = ''; }}>{t('app.cancel')}</Button>
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page fr-btn-danger" onclick={() => void confirmDeleteServer()}>{t('card.delete')}</Button>
      {/snippet}
    </Dialog>
  {/if}

  {#if pendingClose}
    {@const pending = pendingClose}
    <Dialog title={t(closingPane ? 'panes.close' : 'confirm.title')} onClose={cancelClose}>
      <p class="strong">{t('confirm.heading', { title: tabTitle(pending) })}</p>
      <p>{pending.kind === 'local'
        ? t('confirm.local', { shell: pending.host })
        : t('confirm.ssh', { host: pending.host })}</p>
      {#snippet footer()}
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page" onclick={cancelClose}>{t('app.cancel')}</Button>
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page fr-btn-danger" onclick={() => confirmClose(pending.id)}>
          {t(closingPane ? 'panes.close' : 'confirm.close')}
        </Button>
      {/snippet}
    </Dialog>
  {/if}

  {#if hostKeyPrompt}
    <!-- Первый контакт с сервером: отпечатки показываются до открытия сессии. -->
    <Dialog title={t('tofu.title')} onClose={() => { hostKeyPrompt = null; }} busy={hostKeyBusy}>
      <p class="strong">{t('tofu.heading', { host: hostKeyPrompt.alias })}</p>
      <p>{t('tofu.hint')}</p>
      <p>{endpointLabel(hostKeyPrompt.confirmation)}</p>
      <Fingerprint kind={hostKeyPrompt.confirmation.key.kind} value={hostKeyPrompt.confirmation.key.fingerprint} />
      {#snippet footer()}
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page" onclick={() => { hostKeyPrompt = null; }}>{t('app.cancel')}</Button>
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page fr-btn-primary" disabled={hostKeyBusy}
          onclick={() => void acceptHostKey()}>{t('tofu.accept')}</Button>
      {/snippet}
    </Dialog>
  {:else if hostKeyChanged}
    <!-- Известный ключ изменился: подключение запрещено, подтверждение не предлагается. -->
    <Dialog title={t('tofu.changedTitle')} onClose={() => { hostKeyChanged = null; }}>
      <p class="strong">{t('tofu.changedHeading', { host: hostKeyChanged })}</p>
      <p>{t('tofu.changedHint')}</p>
      {#snippet footer()}
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page fr-btn-primary" onclick={() => { hostKeyChanged = null; }}>{t('app.close')}</Button>
      {/snippet}
    </Dialog>
  {:else if connectionError}
    <!-- Подключение не состоялось: понятное описание по причине и текст OpenSSH; закрывается. -->
    <Dialog title={t('sshError.title', { host: connectionError.host })} onClose={() => { connectionError = null; }}>
      <p class="strong">{#if connectionError.kind}{t(('sshError.' + connectionError.kind) as keyof typeof messages)}{:else}{connectionError.text}{/if}</p>
      {#if connectionError.detail}
        <h4 class="connection-title">{t('sshError.details')}</h4>
        <pre class="connection-detail">{connectionError.detail}</pre>
      {/if}
      {#snippet footer()}
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page fr-btn-primary" onclick={() => { connectionError = null; }}>{t('app.close')}</Button>
      {/snippet}
    </Dialog>
  {/if}

  {#if newHostOpen}
    <NewHostDialog onClose={() => { newHostOpen = false; }} onSaved={afterHostSaved} />
  {/if}
</div>

{/if}

{#if !lockState}
  <div class="lock-screen" role="status">
    <div class="lock-card">
      {#if lockStatusError}
        <p class="lock-error">{t('lock.statusUnavailable')}</p>
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page" onclick={retryLockStatus}>{t('lock.retryStatus')}</Button>
      {:else}
        <p>{t('lock.checking')}</p>
      {/if}
    </div>
  </div>
{:else if lockState.locked}
  <div class="lock-screen" role="dialog" aria-modal="true" aria-label={t('lock.label')}>
    <div class="lock-card">
      <div class="lock-mark" aria-hidden="true">🔒</div>
      <h2>{t('lock.title')}</h2>
      {#if lockState.error}
        <p class="lock-error" role="alert">{backend(lockState.error)}</p>
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page biometric" disabled={keychainBusy} onclick={retryKeychain}>
          {t(keychainBusy ? 'lock.checking' : lockState.screen_ready !== undefined ? 'lock.retrySecretService' : 'lock.retryKeychain')}
        </Button>
      {:else if lockState.screen_ready === false}
        <p role="status">{t('applock.screenWait')}</p>
        <Button type="button" variant="unstyled" class="fr-btn fr-btn-page biometric" onclick={refreshLock}>{t('applock.screenCheck')}</Button>
      {:else}
        <p>{t('lock.hint', { touch: lockState.biometric && lockState.biometric_available ? t('lock.touch') : '' })}</p>
        <form onsubmit={(event) => { event.preventDefault(); void unlockWithPin(); }}>
          <input type="password" inputmode="numeric" maxlength="6" autocomplete="off"
            aria-label={t('lock.pin')} placeholder={t('lock.pinPlaceholder')} bind:value={unlockPin}
            disabled={unlocking || retry > 0} />
          <Button type="submit" variant="unstyled" class="fr-btn fr-btn-page" disabled={unlocking || retry > 0 || !validPin(unlockPin)}>
            {unlocking ? t('lock.checking') : t('lock.unlock')}
          </Button>
        </form>
        {#if retry > 0}<small role="status">{t('lock.retry', { seconds: retry })}</small>{/if}
        {#if lockState.biometric && lockState.biometric_available}
          <Button type="button" variant="unstyled" class="fr-btn fr-btn-page biometric" disabled={biometricBusy || retry > 0} onclick={unlockWithBiometric}>
            {biometricBusy ? t('lock.waitingTouch') : t('lock.touchUnlock')}
          </Button>
        {/if}
      {/if}
      {#if unlockError}<p class="lock-error" role="alert">{backend(unlockError)}</p>{/if}
    </div>
  </div>
{/if}

<style>
  :global(body) {
    margin: 0;
    font-family: -apple-system, BlinkMacSystemFont, sans-serif;
  }

  .app {
    height: 100vh;
    display: flex;
    overflow: hidden;
    background: var(--bg);
    color: var(--text);
    font-size: 13px;
  }


  aside {
    width: 220px;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    padding: 14px;
    gap: 8px;
    box-sizing: border-box;
    background: var(--sidebar);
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

  small { color: var(--muted-foreground); overflow-wrap: anywhere; }

  .bottom { margin-top: auto; }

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
    align-items: start;
    gap: 16px;
  }

  article {
    display: flex;
    flex-direction: column;
    box-sizing: border-box;
    height: 205px;
    overflow: auto;
    padding: 8px 14px;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 18px;
    min-width: 0;
  }

  article > * { flex-shrink: 0; }
  .card-header { height: 40px; overflow: auto; }

  article.chosen {
    border-color: var(--ring);
    box-shadow: 0 0 0 1px var(--ring);
  }
  article.chosen .status { color: var(--ring); font-weight: 600; }
  .card-title { justify-content: flex-start; gap: 6px; margin-bottom: 6px; }
  .card-title :global(.unlock) {
    flex-shrink: 0; max-width: 46%; padding: 2px 8px; line-height: 12px; overflow-wrap: anywhere;
  }
  .card-title :global(.concealed) { display: none; }
  .card-title :global(.host-title) {
    white-space: normal;
    overflow-wrap: anywhere;
    line-height: 18px;
  }
  .status {
    margin-left: auto; flex-shrink: 0; max-width: 48%; text-align: right;
    color: var(--muted-foreground); font-size: 10px; overflow-wrap: anywhere;
  }
  .status[title] { cursor: help; text-decoration: underline dotted; text-underline-offset: 2px; }
  .host-info { display: flex; align-items: center; justify-content: space-between; gap: 8px; }

  i {
    width: 8px;
    height: 8px;
    flex-shrink: 0;
    border-radius: 50%;
    background: #777;
  }

  i.ok { background: var(--ring); }
  i.failed { background: var(--error); }

  .actions {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 6px;
    margin: 6px 0;
  }
  article :global(.action) { padding: 3px 4px; line-height: 14px; overflow-wrap: anywhere; }
  .actions :global(.action) { padding-inline: 1px; }
  .monitor-controls, .key-actions {
    display: flex; flex-wrap: wrap; column-gap: 6px;
  }
  .key-actions { margin-top: 6px; }
  .monitor-controls :global(button), .key-actions > :global(button) { margin-top: 6px; }
  .key-actions select { width: 100%; }

  .metric {
    display: grid;
    grid-template-columns: 35px 1fr 44px;
    align-items: center;
    gap: 12px;
    line-height: 12px;
    font-size: 11px;
  }

  .metric + .metric { margin-top: 2px; }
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
    background: var(--ring);
    border-radius: 10px;
  }

  .details {
    color: var(--muted-foreground);
    font-size: 11px;
    margin-top: auto;
    padding-top: 6px;
    line-height: 13px;
    overflow-wrap: anywhere;
  }

  .error { color: var(--error); }

  .terminal-bar {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 12px;
    font-size: 12px;
    overflow: hidden;
  }
  .terminal-bar strong { white-space: nowrap; }
  .terminal-bar .summary { color: var(--muted-foreground); font-size: 12px; white-space: nowrap; }
  .terminal-bar .gap { flex: 1; }
  .window-limit {
    display: flex; align-items: center; gap: 10px; margin: 0;
    padding: 8px 12px; border: 1px solid var(--warning); border-radius: 12px;
    color: var(--foreground); font-size: 12px; flex-shrink: 0;
  }
  .pane-actions { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: 8px; flex-shrink: 0; }
  .connection-title { margin: 14px 0 6px; font-size: 11px; color: var(--muted-foreground); text-transform: uppercase; letter-spacing: .04em; }
  .connection-detail {
    margin: 0; padding: 10px 12px; border: 1px solid var(--border); border-radius: 12px; background: var(--secondary);
    color: var(--foreground); font: 11px/1.5 ui-monospace, Menlo, monospace; white-space: pre-wrap; overflow-wrap: anywhere;
  }

  footer {
    flex-shrink: 0;
    padding-top: 14px;
    color: var(--muted-foreground);
    font-size: 11px;
  }

  i.locked { background: var(--warning); }

  .auth { color: var(--warning); }
  .details p { margin: 0; }
  .interval, .auto { display: flex; align-items: center; gap: 6px; }
  .interval, .auto { color: var(--muted-foreground); font-size: 11px; }
  .interval select { font-size: 11px; padding: 4px 26px 4px 8px; border-radius: 12px; }
  .auto { cursor: pointer; flex-shrink: 0; }
  .auto input {
    appearance: none; width: 26px; height: 16px; padding: 2px; margin: 0;
    border-radius: 12px; background: var(--track); cursor: pointer;
  }
  .auto input::before {
    content: ''; display: block; width: 10px; height: 10px;
    border-radius: 50%; background: var(--muted-foreground);
  }
  .auto input:checked { background: var(--ring); }
  .auto input:checked::before { transform: translateX(10px); background: var(--panel); }

  .lock-screen {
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
  .lock-card p { color: var(--muted-foreground); font-size: 12px; line-height: 1.5; }
  .lock-card form { display: flex; gap: 8px; margin: 18px 0 10px; }
  .lock-card input { flex: 1; letter-spacing: 4px; text-align: center; border-radius: 11px; padding: 9px 12px; }
  :global(.lock-card .fr-btn-page) { border-radius: 11px; padding: 9px 12px; }
  :global(.lock-card .biometric) { width: 100%; margin-top: 6px; }
  .lock-card small { color: var(--muted-foreground); }
  .lock-error { color: var(--error) !important; margin: 10px 0 0; }

  /* Context menu of a server. */
  .fr-server-menu {
    position: fixed;
    z-index: 50;
    min-width: 12rem;
    padding: 0.25rem;
    border: 1px solid var(--border, rgb(0 0 0 / 15%));
    border-radius: 0.5rem;
    background: var(--popover);
    color: var(--popover-foreground);
    box-shadow: 0 8px 24px rgb(0 0 0 / 18%);
  }
  .fr-server-menu :global(.fr-server-menu-item) {
    display: block;
    width: 100%;
    padding: 0.4rem 0.6rem;
    border: 0;
    border-radius: 0.375rem;
    background: none;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .fr-server-menu :global(.fr-server-menu-item):hover,
  .fr-server-menu :global(.fr-server-menu-item):focus-visible {
    background: var(--secondary);
  }
  .theme-row { display: flex; justify-content: flex-end; }
</style>
