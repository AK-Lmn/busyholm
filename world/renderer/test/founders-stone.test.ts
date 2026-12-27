/** The Founders' Stone may be set up long after the island was founded: it takes its place and moves nothing else. */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildLayout } from '../src/layout.ts';
import { hamlet } from './helpers.ts';

test('a stone that comes late leaves every tree outside its own place where it is', () => {
  let made = 0;
  for (let seed = 1; seed <= 500; seed++) {
    const before = { ...hamlet(), seed };
    const stone = { id: 'founders_stone' as const, status: 'complete' as const, stage: 3 as const, progress: 1 };
    const a = buildLayout(before);
    const b = buildLayout({ ...before, structures: [...before.structures, stone] });
    const at = b.byId.get('founders_stone')!;
    assert.deepEqual(b.structures.filter((s) => s.id !== 'founders_stone').map((s) => [s.id, s.x]), a.structures.map((s) => [s.id, s.x]));
    const gone = a.trees.filter((t) => !b.trees.some((u) => u.x === t.x && u.id === t.id && u.behind === t.behind));
    assert.equal(b.trees.length, a.trees.length - gone.length, `seed ${seed}: no new tree`);
    for (const t of gone) assert.ok(Math.abs(t.x - at.x) <= at.def.w / 2 + 3 + 12, `seed ${seed}: ${t.id} at ${t.x}`);
    if (gone.length) made++;
  }
  assert.ok(made > 0, 'some islands had a tree there');
});
