import { sshErrorKinds, type SshErrorKind } from './ssh-error.ts';

export const intervals = [15, 30, 60, 120] as const;
export type Interval = typeof intervals[number];
export type Status = 'unknown' | 'ok' | 'locked' | 'offline' | 'hostkey' | 'password';
export type Metrics = {
  net_rx?: number | null; net_tx?: number | null; history_warning?: string;
  hostname: string; os: string; cpu: number; ram: number; disk: number; uptime: number; load: string;
};
export type HostState = {
  state: Status; busy?: boolean; metrics?: Metrics; updated?: number; message?: string;
  // Причина ошибки подключения по словам OpenSSH; текст остаётся в `message`.
  reason?: SshErrorKind;
};
export type Preferences = { interval: Interval; enabled: string[]; manual: string[]; locked: string[]; paused?: string[] };
export const settingsKey = 'dashboard.monitor.v1';

export const sampleKey = (host: string) => `dashboard.sample.v1.${host}`;

const causes: Status[] = ['locked', 'offline', 'hostkey', 'password'];

export function readSample(raw: string | null): { metrics: Metrics; updated: number } | undefined {
  if (!raw) return;
  try {
    const { metrics, updated } = JSON.parse(raw);
    if (Number.isFinite(updated) && !isNaN(new Date(updated).getTime()) &&
        [metrics?.cpu, metrics?.ram, metrics?.disk, metrics?.uptime].every(Number.isFinite) &&
        [metrics.hostname, metrics.os, metrics.load].every(s => typeof s === 'string')) {
      return { metrics, updated };
    }
  } catch { /* An invalid snapshot must not affect polling or authentication state. */ }
}

export function readPreferences(raw: string | null): Preferences {
  let data;
  try { data = JSON.parse(raw ?? '{}'); } catch { /* Use defaults for invalid storage. */ }
  const aliases = (value: unknown): string[] => Array.isArray(value)
    ? [...new Set(value.filter((s): s is string => typeof s === 'string' && /^[a-zA-Z0-9_.][a-zA-Z0-9_.-]*$/.test(s)))]
    : [];
  const paused = aliases(data?.paused);
  return {
    interval: intervals.includes(data?.interval) ? data.interval : 30,
    enabled: aliases(data?.enabled), manual: aliases(data?.manual), locked: aliases(data?.locked),
    ...(paused.length ? { paused } : {})
  };
}

export function restoreMonitoring(enabled: string[], previouslyEnabled: ReadonlySet<string>, filesChanged = false) {
  // A transferred preference is not local permission to start polling a host.
  return enabled.filter(host => filesChanged || !previouslyEnabled.has(host));
}

export function failure(previous: HostState, error: unknown): HostState {
  const detail = error && typeof error === 'object' && 'state' in error && 'message' in error ? error : null;
  const state = typeof detail?.state === 'string' && causes.includes(detail.state as Status) ? detail.state as Status : 'unknown';
  const reason = detail && 'reason' in detail ? detail.reason : undefined;
  return {
    ...previous, busy: false, state,
    ...(typeof reason === 'string' && sshErrorKinds.includes(reason as SshErrorKind) ? { reason: reason as SshErrorKind } : {}),
    message: String(detail ? detail.message : error)
  };
}

type Task = () => Promise<void>;

// One queue for dashboard actions and polling. Explicit actions take the next free slot.
export class DashboardMonitor {
  private poll: (host: string) => Promise<void>;
  private onError: (host: string, error: unknown) => void;
  private lastStart = new Map<string, number>();
  private now: () => number;
  private pending = new Set<string>();
  private manual = new Map<string, Task>();
  private running = new Set<string>();
  private timer?: ReturnType<typeof setTimeout>;
  private interval: Interval = 30;
  private stopped = false;

  constructor(poll: (host: string) => Promise<void>, onError: (host: string, error: unknown) => void, now = () => performance.now()) {
    this.now = now;
    this.poll = poll;
    this.onError = onError;
  }

  configure(hosts: Iterable<string>, interval: Interval) {
    if (this.stopped) return;
    const next = new Set(hosts);
    if (this.interval !== interval) this.pending.clear();
    for (const host of this.lastStart.keys()) {
      if (!next.has(host)) { this.pending.delete(host); this.lastStart.delete(host); }
    }
    for (const host of next) {
      if (!this.lastStart.has(host)) this.lastStart.set(host, this.running.has(host) ? this.now() : -Infinity);
    }
    this.interval = interval;
    this.pump();
  }

  request(host: string, task: Task) {
    if (this.stopped || !host || this.running.has(host) || this.manual.has(host)) return;
    this.pending.delete(host);
    this.manual.set(host, task);
    this.pump();
  }

  private pump() {
    clearTimeout(this.timer);
    if (this.stopped) return;
    const now = this.now();
    let delay = Infinity;
    for (const [host, last] of this.lastStart) {
      if (this.running.has(host) || this.manual.has(host) || this.pending.has(host)) continue;
      const remaining = last + this.interval * 1000 - now;
      if (remaining <= 0) this.pending.add(host);
      else delay = Math.min(delay, remaining);
    }
    if (Number.isFinite(delay)) this.timer = setTimeout(() => this.pump(), Math.ceil(delay));

    while (!this.stopped && this.running.size < 4) {
      const host = this.manual.keys().next().value ?? this.pending.values().next().value;
      if (host === undefined) return;
      const task = this.manual.get(host) ?? (() => this.poll(host));
      this.manual.delete(host);
      this.pending.delete(host);
      this.running.add(host);
      if (this.lastStart.has(host)) this.lastStart.set(host, now);
      void this.execute(host, task);
    }
  }

  private async execute(host: string, task: Task) {
    try { await task(); }
    catch (error) { if (!this.stopped) this.onError(host, error); }
    finally {
      this.running.delete(host);
      this.pump();
    }
  }

  stop() {
    this.stopped = true;
    clearTimeout(this.timer);
    this.pending.clear();
    this.manual.clear();
    this.lastStart.clear();
  }
}
