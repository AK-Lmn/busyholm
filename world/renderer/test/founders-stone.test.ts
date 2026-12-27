/** The Founders' Stone may be set up long after the island was founded: it takes a free place and moves nothing. */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildLayout } from '../src/layout.ts';
import { hamlet } from './helpers.ts';

test('a stone that comes late finds a free place near the well and leaves everything where it is', () => {
  const away: number[] = [];
  for (let seed = 1; seed <= 500; seed++) {
    const decorations = ['pumpkin_patch', 'bench', 'lantern', 'apple_cart', 'beehives', 'hammock'].map((id, i) => ({ id, slot: (seed * 7 + i * 5) % 16, shown: true }));
    const before = { ...hamlet(), seed, decorations: seed % 2 ? (decorations.filter((d, i) => decorations.findIndex((e) => e.slot === d.slot) === i) as ReturnType<typeof hamlet>['decorations']) : [] };
    const a = buildLayout(before);
    const b = buildLayout({ ...before, structures: [...before.structures, { id: 'founders_stone', status: 'complete', stage: 3, progress: 1 }] });
    const stone = b.byId.get('founders_stone')!;
    assert.deepEqual(b.structures.filter((s) => s !== stone).map((s) => [s.id, s.x]), a.structures.map((s) => [s.id, s.x]), `seed ${seed}`);
    assert.deepEqual([b.trees, b.decorations, b.bell], [a.trees, a.decorations, a.bell], `seed ${seed}`);
    for (const s of a.structures) assert.ok(Math.abs(s.x - stone.x) >= (s.def.w + stone.def.w) / 2, `seed ${seed}: on ${s.id}`);
    for (const t of a.trees.filter((x) => !x.behind)) assert.ok(Math.abs(t.x - stone.x) > stone.def.w / 2, `seed ${seed}: on ${t.id}`);
    for (const d of a.decorations) assert.ok(Math.abs(d.x - stone.x) > stone.def.w / 2, `seed ${seed}: on ${d.id}`);
    away.push(Math.abs(stone.x - 336));
  }
  assert.ok(Math.max(...away) <= 160 && away.some((x) => x > 0) && away.some((x) => x === 0), `moved by up to ${Math.max(...away)}`);
});
