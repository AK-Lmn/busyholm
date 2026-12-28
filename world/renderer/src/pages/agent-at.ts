import type { HitRects, WaitingAgent } from '../api.ts';

/**
 * Residents that wait stand shoulder to shoulder, so their rectangles overlap. The line between two of them is known to
 * half a CSS pixel, since rectangles are published in whole ones. Closer to it than that, the click means neither.
 */
const UNSURE_PX = 0.5;

/**
 * The waiting agent a click at (x, y) means: the resident whose middle is nearest among those under it, or whoever has
 * waited longest for the bell. Null when that is nobody, or not certain.
 */
export function agentAt(msg: HitRects | null, waiting: WaitingAgent[], x: number, y: number): string | null {
  const under = (msg?.rects ?? []).filter((r) => x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h);
  const away = (r: { x: number; w: number }): number => Math.abs(x - (r.x + r.w / 2));
  const [first, second] = under.filter((r) => r.kind === 'resident' && waiting.some((w) => w.id === r.agent)).sort((a, b) => away(a) - away(b));
  // Half of the difference is how far the point is from the line between the two.
  if (first) return second && (away(second) - away(first)) / 2 < UNSURE_PX ? null : (first.agent ?? null);
  return under.some((r) => r.kind === 'bell') ? (waiting[0]?.id ?? null) : null;
}
