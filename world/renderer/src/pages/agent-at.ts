import type { HitRects, WaitingAgent } from '../api.ts';

/** The waiting agent a click at (x, y) means: the resident under it, or whoever has waited longest for the bell. */
export function agentAt(msg: HitRects | null, waiting: WaitingAgent[], x: number, y: number): string | null {
  const under = (msg?.rects ?? []).filter((r) => x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h);
  const resident = under.find((r) => r.kind === 'resident' && waiting.some((w) => w.id === r.agent));
  if (resident) return resident.agent ?? null;
  return under.some((r) => r.kind === 'bell') ? (waiting[0]?.id ?? null) : null;
}
