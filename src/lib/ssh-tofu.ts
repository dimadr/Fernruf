export type HostConfirmation = {
  token: string;
  hostname: string;
  port: number;
  host_key_alias: string | null;
  key: { kind: string; fingerprint: string };
};

export type HostReport = {
  status: string;
  detail: string | null;
  confirmation?: HostConfirmation;
};

export function endpointLabel({ hostname, port, host_key_alias }: HostConfirmation): string {
  const endpoint = hostname.includes(':') ? `[${hostname}]:${port}` : `${hostname}:${port}`;
  return host_key_alias ? `${endpoint} · HostKeyAlias ${host_key_alias}` : endpoint;
}

export function confirmationRequest({ token }: HostConfirmation) {
  return { confirmation: { token } };
}

// Разбиение отпечатка на группы для <wbr>: значение не меняется (конкатенация
// сегментов равна исходной строке), но перенос строки не оставляет один символ.
export function fingerprintSegments(fingerprint: string): string[] {
  const colon = fingerprint.indexOf(':');
  const prefixLength = colon >= 0 && colon <= 10 ? colon + 1 : 0;
  const prefix = fingerprint.slice(0, prefixLength);
  const body = fingerprint.slice(prefixLength);
  const max = 8;
  const minTail = 4;
  const parts: string[] = [];
  let index = 0;
  while (body.length - index > max) {
    let size = max;
    const remaining = body.length - index;
    if (remaining - size < minTail) size = Math.ceil(remaining / 2);
    parts.push(body.slice(index, index + size));
    index += size;
  }
  if (index < body.length) parts.push(body.slice(index));
  if (prefix && parts.length && prefix.length + parts[0].length <= max) {
    parts[0] = prefix + parts[0];
    return parts;
  }
  return prefix ? [prefix, ...parts] : parts;
}
