import {
  defaultWorkspaces, mountedWorkspaceTabs, readWorkspaces, workspaceSnapshot, writeWorkspaces,
  type Workspaces, type WorkspaceSnapshot
} from './workspaces.ts';

export type WorkspaceTransfers = {
  received?: WorkspaceSnapshot;
  syncPending?: boolean;
  backup?: WorkspaceSnapshot;
};

export function readWorkspaceTransfers(raw: string | null): WorkspaceTransfers {
  try {
    const { received, syncPending, backup } = JSON.parse(raw ?? '{}').transfers ?? {};
    const read = (value: WorkspaceSnapshot | undefined) => value?.version === 2 && value.items?.length
      ? normalizeSnapshot(value) : undefined;
    return { received: read(received), syncPending: syncPending === true, backup: read(backup) };
  } catch {
    return {};
  }
}

export function writeWorkspaceStorage(workspaces: Workspaces, transfers: WorkspaceTransfers): string {
  return JSON.stringify({ ...workspaceSnapshot(workspaces), transfers });
}

const key = (snapshot: WorkspaceSnapshot | undefined) => JSON.stringify(snapshot);
const defaultKey = writeWorkspaces(defaultWorkspaces());
const normalizeSnapshot = (snapshot: WorkspaceSnapshot) =>
  workspaceSnapshot(readWorkspaces(JSON.stringify(snapshot)));

export function syncWorkspaceInput(local: WorkspaceSnapshot, transfers: WorkspaceTransfers) {
  // A new installation can receive a layout without publishing its empty default.
  return transfers.received || key(local) !== defaultKey ? local : undefined;
}

export function receiveSyncedWorkspaces(
  local: WorkspaceSnapshot, transfers: WorkspaceTransfers, incoming?: WorkspaceSnapshot,
  submitted?: WorkspaceSnapshot
): WorkspaceTransfers {
  if (!incoming) return transfers;
  const received = normalizeSnapshot(incoming);
  const remoteKey = key(received);
  if (remoteKey === key(transfers.received)) return transfers;
  return { ...transfers, received, syncPending: remoteKey !== key(local) && remoteKey !== key(submitted) };
}

export function receiveBackupWorkspaces(
  local: WorkspaceSnapshot, transfers: WorkspaceTransfers, incoming?: WorkspaceSnapshot | null
): WorkspaceTransfers {
  if (!incoming) return transfers;
  const backup = normalizeSnapshot(incoming);
  return key(backup) === key(local) ? transfers : { ...transfers, backup };
}

export function pendingWorkspaces(transfers: WorkspaceTransfers) {
  if (transfers.backup) return { snapshot: transfers.backup, source: 'backup' as const };
  if (transfers.syncPending && transfers.received) {
    return { snapshot: transfers.received, source: 'sync' as const };
  }
}

export function decideWorkspaces(local: Workspaces, transfers: WorkspaceTransfers, replace: boolean) {
  const pending = pendingWorkspaces(transfers);
  if (!pending || (replace && mountedWorkspaceTabs(local).length)) return;
  const next = replace ? readWorkspaces(JSON.stringify(pending.snapshot)) : local;
  if (replace) {
    // Old asynchronous UI events must not collide with subsequently opened tabs.
    next.nextTabId = Math.max(next.nextTabId, local.nextTabId);
    next.nextWorkspaceId = Math.max(next.nextWorkspaceId, local.nextWorkspaceId);
  }
  return {
    workspaces: next,
    transfers: pending.source === 'backup' ? { ...transfers, backup: undefined }
      : { ...transfers, syncPending: false }
  };
}
