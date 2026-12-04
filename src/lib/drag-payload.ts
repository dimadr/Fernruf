// Drag-and-drop between the sidebar and the workspace area. A server and an open
// session are different things and must never stand in for each other, so each has
// its own data type and the receiver reads only the type it asks for.
export const SERVER_MIME = 'application/x-fernruf-server';
export const TERMINAL_MIME = 'application/x-fernruf-terminal';
// The sidebar's own drag-and-drop (a server into a group) uses this plain marker.
export const SIDEBAR_MOVE = 'application/x-fernruf-sidebar';

export type Dragged = { kind: 'server'; alias: string } | { kind: 'terminal'; tabId: number };

// The drag that is going on in this page. A target must already say in `dragover` whether it
// accepts a drag, and a drag's data cannot be read at that moment. So besides the payload the
// sidebar announces the drag in the page, and a target falls back to that.
let ongoing: Dragged | undefined;

const aliasPattern = /^[a-zA-Z0-9_.][a-zA-Z0-9_.-]*$/;
const validId = (value: unknown): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value > 0;

// What the sidebar puts into a drag: both the typed payload and a plain-text fallback,
// so a drop target that only reads text still gets something meaningful.
export function writeDrag(data: DataTransfer | null, item: Dragged): void {
  ongoing = item;
  if (!data) return;
  const text = item.kind === 'server' ? item.alias : String(item.tabId);
  data.setData(SIDEBAR_MOVE, text);
  data.setData('text/plain', text);
  if (item.kind === 'server') data.setData(SERVER_MIME, JSON.stringify({ alias: item.alias }));
  else data.setData(TERMINAL_MIME, JSON.stringify({ tabId: item.tabId }));
  data.effectAllowed = 'move';
}

// The drag is over: dropped, cancelled or dropped nowhere.
export function endDrag(): void {
  ongoing = undefined;
}

// Read one drag as a typed item, or undefined when it is something else. A payload
// of the wrong shape is treated as "nothing was dropped" rather than guessed at.
// The data wins when it can be read; otherwise only a drag that this page started counts.
export function readDrag(source: DataTransfer | null): Dragged | undefined {
  if (!source) return undefined;
  const types = Array.from(source.types);
  // Our payload is visible: it decides, even when it turns out malformed.
  if (types.includes(TERMINAL_MIME) || types.includes(SERVER_MIME)) return readStored(source);
  // Nothing of ours is visible: either the data stays hidden until the drop, or it is not our
  // drag at all. Only a drag that this page started tells the two apart.
  return ongoing;
}

function readStored(data: DataTransfer): Dragged | undefined {
  const types = Array.from(data.types);
  if (types.includes(TERMINAL_MIME)) {
    const parsed = parse(data.getData(TERMINAL_MIME));
    return parsed && validId(parsed.tabId) ? { kind: 'terminal', tabId: parsed.tabId } : undefined;
  }
  if (types.includes(SERVER_MIME)) {
    const parsed = parse(data.getData(SERVER_MIME));
    return parsed && typeof parsed.alias === 'string' && aliasPattern.test(parsed.alias)
      ? { kind: 'server', alias: parsed.alias } : undefined;
  }
  return undefined;
}

// True while a drag is over a target that accepts it, so the target can allow the drop.
export const acceptsDrag = (data: DataTransfer | null): boolean =>
  Array.from(data?.types ?? []).some(type => type === SERVER_MIME || type === TERMINAL_MIME);

function parse(text: string): Record<string, unknown> | undefined {
  try {
    const value: unknown = JSON.parse(text);
    return value && typeof value === 'object' ? value as Record<string, unknown> : undefined;
  } catch {
    return undefined;
  }
}
