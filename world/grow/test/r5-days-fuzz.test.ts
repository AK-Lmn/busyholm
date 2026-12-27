// Round-5 property and fuzz tests for the progression engine's calendar and fold.
// Invented data only, seeded (BH_FUZZ_SEED, BH_FUZZ_ITERS; defaults keep CI quick).
//
// - dayNumber agrees with an independent reference (Date.UTC) on random valid dates,
//   and dayString/dayNumber round-trip over a wide range.
// - grow() on random schema-valid cases never throws, never mutates its inputs, stays
//   schema-valid, is deterministic, keeps resources within earned, and never takes back
//   a completed structure when folded through a later day.

import { test } from "node:test";
import assert from "node:assert/strict";
import { grow } from "../src/grow.ts";
import { dayNumber, dayString, isoWeekday, weekStart } from "../src/days.ts";
import { genCase } from "./gen.ts";
import { assertWorldValid, clone, deepFreeze } from "./helpers.ts";

const ITERS = Number(process.env.BH_FUZZ_ITERS ?? 300);
const MASTER = Number(process.env.BH_FUZZ_SEED ?? 0x5eed);

function mulberry32(a: number): () => number {
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

test("r5: dayNumber agrees with Date.UTC and round-trips", () => {
  const rnd = mulberry32(MASTER);
  const int = (n: number) => Math.floor(rnd() * n);
  for (let i = 0; i < ITERS * 10; i++) {
    const y = 1970 + int(131); // 1970..2100, where Date.UTC is unambiguous
    const m = 1 + int(12);
    const d = 1 + int(28);
    const s = `${y}-${String(m).padStart(2, "0")}-${String(d).padStart(2, "0")}`;
    const want = Date.UTC(y, m - 1, d) / 86400000;
    assert.equal(dayNumber(s), want, `dayNumber(${s})`);
    assert.equal(dayString(dayNumber(s)), s, `round-trip ${s}`);
  }
  for (let i = 0; i < ITERS * 10; i++) {
    const n = -200000 + int(400001);
    assert.equal(dayNumber(dayString(n)), n, `round-trip day number ${n}`);
  }
  // Shape-valid but impossible dates are normalised the way the civil algorithm counts them,
  // checked against an independent Date.UTC reference.
  const impossible: Array<[string, number, number, number]> = [
    ["2026-02-30", 2026, 3, 2],
    ["2024-02-30", 2024, 3, 1], // a leap year
    ["2026-02-29", 2026, 3, 1], // 2026 is not a leap year
    ["2024-02-29", 2024, 2, 29], // 2024 is
    ["2026-04-31", 2026, 5, 1],
    ["2026-12-31", 2026, 12, 31],
  ];
  for (const [s, y, m, d] of impossible) {
    assert.equal(dayNumber(s), Date.UTC(y, m - 1, d) / 86400000, `dayNumber(${s})`);
  }
  // Strings outside the contract shape (convention 9: month 01 to 12, day 01 to 31) throw.
  for (const bad of [
    "",
    "2026-1-1",
    "2026-01-1",
    "26-01-01",
    "2026-013-01",
    "2026-00-10",
    "2026-13-01",
    "2026-01-00",
    "2026-01-32",
    "abc",
    "2026-02-30x",
    " 2026-01-01",
    "2026-01-01 ",
  ]) {
    assert.throws(() => dayNumber(bad), /not a day/, `expected ${JSON.stringify(bad)} to throw`);
  }
});

test("r5: weekday and week rules hold on random days", () => {
  const rnd = mulberry32(MASTER ^ 0x9e3779b9);
  const int = (n: number) => Math.floor(rnd() * n);
  assert.equal(isoWeekday(dayNumber("1970-01-01")), 4, "1970-01-01 was a Thursday");
  for (let i = 0; i < ITERS * 10; i++) {
    const n = -100000 + int(200001);
    const w = isoWeekday(n);
    assert.ok(w >= 1 && w <= 7, `weekday ${w} of ${n}`);
    const ws = weekStart(n);
    assert.equal(isoWeekday(ws), 1, `weekStart(${n}) is a Monday`);
    assert.ok(ws <= n && n < ws + 7, `weekStart(${n}) contains ${n}`);
  }
});

test("r5: grow on random cases stays valid, deterministic and monotone", () => {
  for (let i = 0; i < ITERS; i++) {
    const c = genCase(MASTER, i);
    const label = `case ${i} (master ${MASTER})`;
    const frozen = deepFreeze(clone({ ledger: c.ledger, choices: c.choices }));
    const w1 = grow(c.seed, frozen.ledger, frozen.choices);
    assertWorldValid(w1, label);
    // Deterministic: the same inputs give the same world.
    const w2 = grow(c.seed, c.ledger, c.choices);
    assert.deepEqual(w1, w2, `${label}: not deterministic`);
    // Resources stay within what was earned, and never negative.
    for (const k of ["planks", "stone", "seeds"] as const) {
      assert.ok(w1.resources[k] >= 0, `${label}: negative ${k}`);
      assert.ok(w1.resources[k] <= w1.earned[k], `${label}: ${k} above earned`);
      assert.ok(w1.earned[k] >= 0, `${label}: negative earned ${k}`);
    }
    // The fold never ends before the founding day.
    assert.ok(dayNumber(w1.as_of_day) >= dayNumber(c.ledger.founded_day), `${label}: as_of_day before founding`);
    // Folding through a later day never takes back a completed structure.
    const end = dayNumber(w1.as_of_day);
    const founded = dayNumber(c.ledger.founded_day);
    if (end > founded) {
      const mid = founded + Math.floor((end - founded) / 2);
      const earlier = grow(c.seed, c.ledger, c.choices, { asOfDay: dayString(mid) });
      assertWorldValid(earlier, `${label} asOf ${mid}`);
      const done = (w: typeof w1) => new Set(w.structures.filter((s) => s.status === "complete").map((s) => s.id));
      const before = done(earlier);
      const after = done(w1);
      for (const id of before) assert.ok(after.has(id), `${label}: ${id} completed by day ${mid} is taken back at ${end}`);
    }
  }
});
