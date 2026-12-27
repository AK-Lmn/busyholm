/** A click on the strip finds the agent that waits; everything else on the strip stays click-through. */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRenderer } from '../src/index.ts';
import { agentAt } from '../src/pages/agent-at.ts';
import type { HitRects, Renderer, RendererOptions } from '../src/api.ts';
import { agent, hamlet, moment, snapshot, hexId, T0 } from './helpers.ts';

const [A, B, C] = [hexId(1), hexId(2), hexId(3)];

function strip(clickable: RendererOptions['clickable']): { r: Renderer; sent: HitRects[] } {
  const sent: HitRects[] = [];
  const r = createRenderer({
    surface: 'strip', width: 1440, height: 120, dpr: 2, scheduler: 'manual', clickable,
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
