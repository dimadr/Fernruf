export const lockTimeouts = [60, 300, 600, 900, 1800] as const;

export type LockStatus = {
  configured: boolean;
  locked: boolean;
  lock_epoch: number;
  timeout_secs: number;
  biometric: boolean;
  biometric_available: boolean;
  retry_after_secs: number;
  error: string | null;
};

type LockVersion = Pick<LockStatus, 'locked' | 'lock_epoch' | 'error'>;

export function staleLockStatus(current: LockVersion, incoming: LockVersion): boolean {
  if (incoming.lock_epoch !== current.lock_epoch) return incoming.lock_epoch < current.lock_epoch;
  // Within an epoch, unlock and successful recovery of Keychain are irreversible.
  return (!current.locked && incoming.locked) || (!current.error && !!incoming.error);
}

// Intercept the application shortcut before xterm's textarea handles it.
// Leave all other combinations (especially Ctrl+L) to the focused control.
export function consumeLockShortcut(event: KeyboardEvent, isMac: boolean): boolean {
  if (event.altKey || event.isComposing) return false;
  const modifier = isMac
    ? event.metaKey && !event.ctrlKey && !event.shiftKey
    : event.ctrlKey && event.shiftKey && !event.metaKey;
  if (!modifier || (event.code !== 'KeyL' && event.key.toLowerCase() !== 'l')) return false;
  event.preventDefault();
  event.stopPropagation();
  return !event.repeat;
}

export function validPin(value: string): boolean {
  return /^\d{6}$/.test(value);
}

export function timeoutLabel(seconds: number): string {
  if (seconds < 60 || seconds % 60 !== 0) return `${seconds} с`;
  const minutes = seconds / 60;
  return `${minutes} ${minutes === 1 ? 'минута' : minutes < 5 ? 'минуты' : 'минут'}`;
}

// Ключ перевода и число для подписи таймаута: формы множественного числа зависят от языка.
export function timeoutForm(seconds: number): {
  key: 'applock.seconds' | 'applock.minute' | 'applock.minutesFew' | 'applock.minutesMany'; n: number;
} {
  if (seconds < 60 || seconds % 60 !== 0) return { key: 'applock.seconds', n: seconds };
  const minutes = seconds / 60;
  return { key: minutes === 1 ? 'applock.minute' : minutes < 5 ? 'applock.minutesFew' : 'applock.minutesMany', n: minutes };
}

export function remainingDelay(seconds: number, elapsed: number): number {
  return Math.max(0, Math.max(0, seconds) - Math.max(0, Math.floor(elapsed)));
}
