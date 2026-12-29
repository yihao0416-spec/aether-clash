export const WINDOW_THRESHOLD = 96;

/** Keep two extra rows at each edge for scrolling and keyboard navigation. */
export function visibleRows(count: number, top: number, height: number, pitch: number) {
  const visible = Math.ceil(height / pitch) + 1;
  // A filter or a new snapshot can shrink the list before the browser clamps scrollTop.
  const first = Math.max(0, Math.min(Math.floor(top / pitch), count - visible));
  return { start: Math.max(0, first - 2), end: Math.min(count, first + visible + 2) };
}

/** A gap of any length costs one CSS track. Keep the adjacent tab stops
 * mounted even when the user scrolls the focused card out of view. */
export function gridWindow(
  count: number, columns: number, top: number, height: number, rowHeight: number, gap: number,
  focused: number | null,
) {
  const pitch = rowHeight + gap;
  const rows = Math.ceil(count / columns);
  const windowed = count > WINDOW_THRESHOLD;
  const range = windowed ? visibleRows(rows, top, height, pitch) : { start: 0, end: rows };
  const indices = new Set<number>();
  for (let i = range.start * columns; i < Math.min(count, range.end * columns); i++) indices.add(i);
  if (focused !== null && focused >= 0 && focused < count) {
    for (let i = Math.max(0, focused - 1); i <= Math.min(count - 1, focused + 1); i++) indices.add(i);
  }

  const tracks: string[] = [];
  let next = 0;
  function skipTo(row: number) {
    if (row > next) tracks.push(`${(row - next) * pitch - gap}px`);
  }
  const cells = [...indices].sort((a, b) => a - b).map((index) => {
    const row = Math.floor(index / columns);
    if (row >= next) {
      skipTo(row);
      tracks.push(`${rowHeight}px`);
      next = row + 1;
    }
    return { index, row: windowed ? tracks.length : null, column: windowed ? index % columns + 1 : null };
  });
  skipTo(rows);
  return { cells, template: windowed ? tracks.join(' ') : null };
}
