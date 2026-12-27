/** A click on the strip finds the agent that waits; everything else on the strip stays click-through. */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRenderer } from '../src/index.ts';
import { agentAt } from '../src/pages/agent-at.ts';
import type { HitRects, Renderer, RendererOptions } from '../src/api.ts';
import { agent, hamlet, moment, snapshot, hexId, T0 } from './helpers.ts';

const [A, B, C] = [hexId(1), hexId(2), hexId(3)];

function strip(clickable: RendererOptions['clickable'], view: Partial<RendererOptions> = {}): { r: Renderer; sent: HitRects[] } {
  const sent: HitRects[] = [];
  const r = createRenderer({
    surface: 'strip', width: 1440, height: 120, dpr: 2, scheduler: 'manual', clickable, ...view,
    date: () => new Date(2026, 9, 12, 16, 0, 0), onHitRects: (m) => sent.push(m),
  });
  r.setWorld(hamlet());
  r.setSnapshot(snapshot([agent(1), agent(2, { ordinal: 2 }), agent(3, { ordinal: 3 })], { t: T0 }));
  r.advance(4000);
  return { r, sent };
}
const ask = (r: Renderer, id: string, t: number) => r.pushMoment(moment({ kind: 'needs_you', agent: id, tool: 'claude', reason: 'permission', t }));
const middle = (b: { x: number; y: number; w: number; h: number }): [number, number] => [b.x + b.w / 2, b.y + b.h / 2];

test('only the bell and the residents that wait take clicks, and each leads to its agent', () => {
  const { r, sent } = strip('alerts');
  assert.deepEqual(r.lastHitRects()?.rects ?? [], [], 'residents at work are click-through');
  assert.ok(sent.length <= 1, `residents that move under a click-through strip send nothing (${sent.length} messages)`);
  ask(r, B, T0 + 4000);
  r.advance(1000);
  ask(r, C, T0 + 5000);
  r.advance(12000);
  const rects = r.lastHitRects()!.rects;
  assert.deepEqual(rects.map((x) => x.agent ?? x.kind).sort(), [B, C, 'bell'].sort());
  for (const id of [B, C]) {
    const box = rects.find((x) => x.agent === id)!;
    const alone = { ...r.lastHitRects()!, rects: [box, rects.find((x) => x.kind === 'bell')!] };
    assert.equal(agentAt(alone, r.waiting(), ...middle(box)), id);
  }
  const bell = rects.find((x) => x.kind === 'bell')!;
  assert.equal(agentAt({ ...r.lastHitRects()!, rects: [bell] }, r.waiting(), ...middle(bell)), B, 'the bell means whoever waits longest');
  assert.equal(agentAt(r.lastHitRects(), r.waiting(), 5, 5), null);
  assert.equal(agentAt(null, r.waiting(), 5, 5), null);

  r.setSnapshot(snapshot([agent(1), agent(2, { ordinal: 2 }), agent(3, { ordinal: 3 })], { t: T0 + 20000 }));
  r.advance(1000);
  assert.deepEqual(r.lastHitRects()!.rects, [], 'answered: click-through again');
  assert.equal(r.errors().length, 0);
});

test('a page that cannot act on a click claims none', () => {
  const { r } = strip('none');
  ask(r, A, T0 + 4000);
  r.advance(12000);
  assert.deepEqual(r.lastHitRects()?.rects ?? [], []);
  const all = strip('all').r;
  assert.equal(all.lastHitRects()!.rects.length, 3, 'without the option every resident is published, as before');
});

test('of residents that wait side by side, the one whose middle is nearest gets the click', () => {
  // The narrowest display of a Mac, a laptop, a large one; the lowest, the usual and the highest strip; 100%, 150% and 200%.
  for (const width of [1024, 1280, 1470, 1920]) for (const height of [72, 112, 160]) for (const dpr of [1, 1.5, 2]) {
    const { r } = strip('alerts', { width, height, dpr });
    const ids = [C, A, B]; // in the order in which they begin to wait
    ids.forEach((id, i) => (ask(r, id, T0 + 4000 + 1000 * i), r.advance(1000)));
    r.advance(12000);
    const msg = r.lastHitRects()!;
    const bell = msg.rects.find((b) => b.kind === 'bell')!;
    const row = msg.rects.filter((b) => b.kind === 'resident').sort((a, b) => a.x - b.x);
    const where = `${width}x${height} at ${dpr}`;
    assert.deepEqual(row.map((b) => b.agent), [...ids].reverse(), `${where}: who has waited longest stands nearest to the bell`);
    const at = (x: number): string | null => agentAt(msg, r.waiting(), x, row[0].y + row[0].h / 2);
    for (const box of row) for (const off of [-3, -2, -1, 0, 1, 2, 3]) {
      assert.equal(at(middle(box)[0] + off), box.agent, `${where}: ${off} px from the middle of its figure`);
    }
    for (let i = 1; i < row.length; i++) {
      const line = (middle(row[i - 1])[0] + middle(row[i])[0]) / 2;
      assert.equal(at(line), null, `${where}: between two of them nothing happens`);
      assert.deepEqual([at(line - 0.5), at(line + 0.5)], [row[i - 1].agent, row[i].agent], `${where}: half a pixel further it is certain`);
    }
    // All of the bell means whoever has waited longest, also where that one stands in front of it.
    for (let x = bell.x; x < bell.x + bell.w; x++) for (let y = bell.y; y < bell.y + bell.h; y++) {
      assert.equal(agentAt(msg, r.waiting(), x, y), C, `${where}: the bell at ${x},${y}`);
    }
    assert.equal(r.errors().length, 0);
  }
});
