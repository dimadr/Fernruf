export type Metric = 'cpu' | 'ram' | 'disk' | 'net_rx' | 'net_tx';
export type Point = Record<Metric, number | null> & { at: number; gap: boolean; net_gap: boolean };
export type Series = { start: number; end: number; retention: number; points: Point[] };

// SVG subpaths retain isolated observations and never interpolate through a missing sample.
export function trace(series: Series, key: Metric, max: number) {
  let connected = false;
  const parts: string[] = [];
  for (const p of series.points) {
    const value = p[key];
    if (value === null || !Number.isFinite(value)) { connected = false; continue; }
    const x = ((p.at - series.start) / (series.end - series.start) * 360).toFixed(2);
    const y = (82 - Math.min(1, Math.max(0, value / max)) * 78).toFixed(2);
    const move = !connected || p.gap || (key.startsWith('net_') && p.net_gap);
    parts.push(move ? `M${x} ${y}h0.01` : `L${x} ${y}`);
    connected = true;
  }
  return parts.join(' ');
}

// Подписи единиц можно передать на языке интерфейса; по умолчанию — русские.
export function rate(value: number, units: readonly string[] = ['Б/с', 'КиБ/с', 'МиБ/с', 'ГиБ/с', 'ТиБ/с']) {
  let n = 0;
  while (value >= 1024 && n < units.length - 1) { value /= 1024; n++; }
  return `${Number(value.toFixed(1))} ${units[n]}`;
}
