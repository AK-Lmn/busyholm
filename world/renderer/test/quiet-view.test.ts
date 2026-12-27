/** What the canvas view keeps in memory: only the sprites on the island, and no second background after a crossfade. */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRenderer } from '../src/browser.ts';
import { agent, hamlet, snapshot } from './helpers.ts';

/** A canvas that has a size and takes every drawing call. */
class FakeCanvas {
  style = {};
  width: number;
  height: number;
  private context = new Proxy({} as Record<string, unknown>, {
    get: (own, name: string) => {
      if (name in own) return own[name];
      if (name === 'getTransform') return () => ({ a: 1, b: 0, c: 0, d: 1, e: 0, f: 0, inverse() { return this; }, multiply() { return this; } });
      if (name === 'createImageData' || name === 'getImageData') return (w: number, h: number) => ({ data: new Uint8ClampedArray(w * h * 4) });
      if (name.startsWith('create')) return () => ({ addColorStop() {}, setTransform() {} });
      return () => undefined;
    },
  });
  constructor(w = 1, h = 1) { this.width = w; this.height = h; }
  getContext() { return this.context; }
}

function strip(run: (r: ReturnType<typeof createRenderer>, at: (hour: number) => void) => void): void {
  const g = globalThis as unknown as Record<string, unknown>;
  const before = ['OffscreenCanvas', 'DOMMatrix', 'Path2D'].map((k) => [k, g[k]] as const);
  g.OffscreenCanvas = FakeCanvas;
  g.DOMMatrix = class { translate() { return this; } scale() { return this; } };
  g.Path2D ??= class { moveTo() {} lineTo() {} closePath() {} quadraticCurveTo() {} bezierCurveTo() {} addPath() {} rect() {} ellipse() {} arc() {} };
  try {
    let now = new Date(2026, 9, 12, 12, 0, 0);
    const r = createRenderer({ surface: 'strip', width: 1440, height: 112, dpr: 2, canvas: new FakeCanvas() as unknown as HTMLCanvasElement, scheduler: 'manual', date: () => now });
    r.setWorld(hamlet());
    run(r, (hour) => { now = new Date(2026, 9, 12, hour, 0, 0); });
    assert.deepEqual(r.errors(), []);
    r.destroy();
  } finally {
    for (const [k, v] of before) g[k] = v;
  }
}

test('an empty island loads no residents, the first one that comes brings its own', () => {
  strip((r) => {
    r.setSnapshot(snapshot([]));
    r.advance(3000);
    const empty = r.debugMemory();
    assert.ok(empty.atlasMB > 0);
    r.setSnapshot(snapshot([agent(1)]));
    r.advance(3000);
    const one = r.debugMemory();
    assert.ok(empty.atlasMB < one.atlasMB, `empty ${empty.atlasMB} MB, one resident ${one.atlasMB} MB`);
  });
});

test('the background of the old light goes when the crossfade is over', () => {
  strip((r, at) => {
    r.setSnapshot(snapshot([]));
    r.advance(3000);
    const calm = r.debugMemory();
    at(19);
    let most = 0;
    for (let i = 0; i < 400; i++) { r.advance(100); most = Math.max(most, r.debugMemory().bgMB); }
    assert.ok(most > calm.bgMB, 'the light changed and faded');
    assert.equal(r.debugMemory().prevPlanesMB, 0);
    assert.equal(r.debugMemory().bgMB, calm.bgMB);
  });
});
