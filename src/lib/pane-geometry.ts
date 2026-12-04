import { selectedPane, type Pane, type PaneLayout, type PaneNode, type SplitAxis } from './terminal-panes.ts';

export type Rectangle = { x: number; y: number; width: number; height: number };
type Size = Pick<Rectangle, 'width' | 'height'>;
export type PlacedPane = { pane: Pane; rectangle: Rectangle };
export type Divider = { id: number; axis: SplitAxis; ratio: number; length: number; rectangle: Rectangle };

const GUTTER = 8;
const MIN_PANE = { width: 220, height: 144 };

export function paneGeometry(layout: PaneLayout, width: number, height: number) {
  const tree = layout.maximized ? selectedPane(layout) : layout.root;
  const sizes = new Map<number, Size>();
  const panes: PlacedPane[] = [];
  const dividers: Divider[] = [];

  function measure(node: PaneNode): Size {
    let size = MIN_PANE;
    if (node.kind === 'split') {
      const first = measure(node.first);
      const second = measure(node.second);
      size = node.axis === 'x'
        ? { width: first.width + GUTTER + second.width, height: Math.max(first.height, second.height) }
        : { width: Math.max(first.width, second.width), height: first.height + GUTTER + second.height };
    }
    sizes.set(node.id, size);
    return size;
  }

  function place(node: PaneNode, rect: Rectangle) {
    if (node.kind === 'pane') {
      panes.push({ pane: node, rectangle: rect });
      return;
    }
    const horizontal = node.axis === 'x';
    const span = horizontal ? 'width' : 'height';
    const offset = horizontal ? 'x' : 'y';
    const length = rect[span] - GUTTER;
    const firstMin = sizes.get(node.first.id)![span];
    const secondMin = sizes.get(node.second.id)![span];
    const first = Math.min(length - secondMin, Math.max(firstMin, Math.round(length * node.ratio)));
    const dividerAt = rect[offset] + first;
    dividers.push({
      id: node.id, axis: node.axis, ratio: first / length, length,
      rectangle: { ...rect, [offset]: dividerAt, [span]: GUTTER }
    });
    place(node.first, { ...rect, [span]: first });
    place(node.second, { ...rect, [offset]: dividerAt + GUTTER, [span]: length - first });
  }

  const min = measure(tree);
  const canvas = { width: Math.max(width, min.width), height: Math.max(height, min.height) };
  place(tree, { x: 0, y: 0, ...canvas });
  return { ...canvas, panes, dividers };
}
