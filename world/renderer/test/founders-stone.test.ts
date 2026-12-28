/** The Founders' Stone may be set up long after the island was founded: it takes a free place and moves nothing. */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildLayout } from '../src/layout.ts';
import type { World } from '../../../contracts/ts/src/types.ts';
import { hamlet } from './helpers.ts';

const DECORATIONS = ['wildflowers', 'log_pile', 'lantern', 'bench', 'birdhouse', 'reeds', 'bunting', 'leaf_pile', 'signpost', 'wheelbarrow', 'flower_boxes', 'washing_line', 'snowman', 'scarecrow', 'beehives', 'pumpkin_patch', 'duck_house', 'hammock', 'sledge', 'apple_cart', 'market_stalls'];

test('a stone that comes late finds a free place and leaves everything where it is', () => {
  const away: number[] = [];
  for (let seed = 1; seed <= 600; seed++) {
    // From an empty island to one with every decoration, on slots of their own (5 and 64 have no common factor).
    const decorations: World['decorations'] = DECORATIONS.slice(0, seed % (DECORATIONS.length + 1)).map((id, i) => ({ id, slot: (seed * 7 + i * 5) % 64, shown: true }));
    const before: World = { ...hamlet(), seed, decorations };
    const a = buildLayout(before);
    const b = buildLayout({ ...before, structures: [...before.structures, { id: 'founders_stone', status: 'complete', stage: 3, progress: 1 }] });
    const stone = b.byId.get('founders_stone')!;
    assert.deepEqual(b.structures.filter((s) => s !== stone).map((s) => [s.id, s.x]), a.structures.map((s) => [s.id, s.x]), `seed ${seed}`);
    assert.deepEqual([b.trees, b.decorations, b.bell], [a.trees, a.decorations, a.bell], `seed ${seed}`);
    for (const s of a.structures) assert.ok(Math.abs(s.x - stone.x) >= (s.def.w + stone.def.w) / 2, `seed ${seed}: on ${s.id}`);
    for (const t of [...a.trees.filter((x) => !x.behind), ...a.decorations]) assert.ok(Math.abs(t.x - stone.x) > stone.def.w / 2, `seed ${seed}: on ${t.id}`);
    if (!decorations.length) away.push(Math.abs(stone.x - 336));
  }
  // Decorations fill the island up; without them there is room between the well and the workshops.
  assert.ok(away.length > 20 && Math.max(...away) <= 160, `away by ${away.sort((x, y) => x - y)}`);
});
