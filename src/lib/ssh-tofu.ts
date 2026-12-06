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
