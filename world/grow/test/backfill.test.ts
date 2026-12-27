// WP-08 acceptance test 4: the history backfill never exceeds its cap (SPEC 4.5: at most 50 planks,
// 24 stone and 6 seeds whatever the history size), and engraves the Founders' Stone.
import { test } from "node:test";
import assert from "node:assert/strict";
import type { Counts, DayTools, Ledger } from "@busyholm/contracts";
import { grow } from "../src/grow.ts";
import { BACKFILL_CAP } from "../src/config.ts";
import { dayNumber, dayString } from "../src/days.ts";
import { EMPTY_CHOICES } from "../sim/simulate.ts";
import { genCase } from "./gen.ts";
import { clone } from "./helpers.ts";

const big: Counts = {
  turns: 1_000_000, interrupted_turns: 0, sessions: 64, working_seconds: 90_000, needs_you: 0,
  errors: 0, recovered: 0, limit_hits: 0, subagent_turns: 0,
};

function ledgerWithBackfill(days: number, perTool: DayTools): Ledger {
  const founded = dayNumber("2026-10-12");
  const bdays: Record<string, DayTools> = {};
  for (let k = 1; k <= days; k++) bdays[dayString(founded - k)] = clone(perTool);
  return {
    schema_version: 1, privacy: { containsText: false }, seed: 99, founded_day: "2026-10-12",
    hooks_first_connected_day: "2026-10-12", days: {}, backfill: { imported_at: 1_760_270_400_000, days: bdays },
  };
}

const withoutBackfill = (l: Ledger): Ledger => ({ ...clone(l), backfill: null });

test("a huge 31-day history earns exactly the cap, never more", () => {
  const l = ledgerWithBackfill(31, { claude: big, codex: big, opencode: big });
  const a = grow(l.seed, l, EMPTY_CHOICES).earned;
  const b = grow(l.seed, withoutBackfill(l), EMPTY_CHOICES).earned;
  assert.equal(a.planks - b.planks, BACKFILL_CAP.planks);
  assert.equal(a.stone - b.stone, BACKFILL_CAP.stone);
  assert.equal(a.seeds - b.seeds, BACKFILL_CAP.seeds);
});

test("random backfills never add more than the cap, on any day of the world", () => {
  let withBackfill = 0;
  for (let i = 0; i < 400; i++) {
    const c = genCase(0xbac, i);
    if (c.ledger.backfill === null) continue;
    withBackfill++;
    for (const extra of [0, 3, 30]) {
      const asOfDay = dayString(dayNumber(c.ledger.founded_day) + extra);
      const a = grow(c.seed, c.ledger, c.choices, { asOfDay }).earned;
      const b = grow(c.seed, withoutBackfill(c.ledger), c.choices, { asOfDay }).earned;
      assert.ok(a.planks - b.planks <= BACKFILL_CAP.planks + 1e-9, `case ${i}: backfill planks ${a.planks - b.planks}`);
      assert.ok(a.stone - b.stone <= BACKFILL_CAP.stone + 1e-9, `case ${i}: backfill stone ${a.stone - b.stone}`);
      assert.ok(a.seeds - b.seeds <= BACKFILL_CAP.seeds + 1e-9, `case ${i}: backfill seeds ${a.seeds - b.seeds}`);
      assert.ok(a.planks >= b.planks && a.stone >= b.stone && a.seeds >= b.seeds, `case ${i}: backfill took something away`);
    }
  }
  assert.ok(withBackfill > 50, `only ${withBackfill} generated cases had a backfill`);
});

test("a small history earns what its days earn, under the cap", () => {
  const l = ledgerWithBackfill(2, { claude: { ...big, turns: 3, working_seconds: 1800, sessions: 1 } });
  const a = grow(l.seed, l, EMPTY_CHOICES).earned;
  const b = grow(l.seed, withoutBackfill(l), EMPTY_CHOICES).earned;
  assert.ok(a.planks - b.planks > 0 && a.planks - b.planks < BACKFILL_CAP.planks);
  assert.ok(a.stone - b.stone > 0 && a.stone - b.stone < BACKFILL_CAP.stone);
});

test("the Founders' Stone is engraved with the history's counts and stands from the day of the import", () => {
  const l = ledgerWithBackfill(5, { claude: { ...big, turns: 10, sessions: 2, working_seconds: 7200 }, codex: { ...big, turns: 4, sessions: 1, working_seconds: 1800 } });
  const w = grow(l.seed, l, EMPTY_CHOICES);
  assert.deepEqual(w.founders_stone, { days: 5, turns: 70, sessions: 15, working_hours: 12.5 });
  const s = w.structures.find((x) => x.id === "founders_stone");
  assert.ok(s !== undefined && s.status === "complete" && s.completed_day === l.founded_day);
});

test("history does not count toward live stats or milestones", () => {
  const l = ledgerWithBackfill(31, { claude: big });
  const w = grow(l.seed, l, EMPTY_CHOICES);
  assert.equal(w.stats.lifetime_turns, 0);
  assert.equal(w.stats.active_days, 0);
  assert.deepEqual(w.milestones, []);
});

test("no backfill, or a backfill with no days, means no Founders' Stone", () => {
  const l = ledgerWithBackfill(0, {});
  for (const ledger of [l, withoutBackfill(l)]) {
    const w = grow(ledger.seed, ledger, EMPTY_CHOICES);
    assert.equal(w.founders_stone, null);
    assert.ok(!w.structures.some((s) => s.id === "founders_stone"));
  }
});

test("an old island keeps every building, its look and its day when a history is imported later", () => {
  let changed = 0;
  for (let i = 0; i < 400; i++) {
    const c = genCase(0x1ed, i);
    const today = dayString(Math.max(dayNumber(c.ledger.hooks_first_connected_day ?? c.ledger.founded_day), dayNumber(c.ledger.founded_day), ...Object.keys(c.ledger.days).map(dayNumber), ...c.choices.log.map((e) => dayNumber(e.day))) + 1);
    const old = { ...clone(c.ledger), backfill: null };
    const counts = { ...big, turns: 12, working_seconds: 9000, sessions: 2 };
    const imported: Ledger = { ...old, backfill: { imported_at: dayNumber(today) * 86_400_000 + 43_200_000, days: { "2020-01-01": { claude: counts }, "2020-01-02": { codex: counts }, "2020-01-03": { claude: counts } } } };
    const yesterday = { asOfDay: dayString(dayNumber(today) - 1) };
    assert.deepEqual(grow(c.seed, imported, c.choices, yesterday), grow(c.seed, old, c.choices, yesterday), `case ${i}: the past is the past`);
    const before = grow(c.seed, old, c.choices, { asOfDay: today });
    const after = grow(c.seed, imported, c.choices);
    assert.equal(after.as_of_day, today);
    for (const s of before.structures.filter((x) => x.status === "complete")) {
      assert.deepEqual(after.structures.find((x) => x.id === s.id), s, `case ${i}: ${s.id}`);
    }
    if (after.structures.filter((s) => s.status === "complete").length > before.structures.filter((s) => s.status === "complete").length + 1) changed++;
    assert.equal(after.structures.find((s) => s.id === "founders_stone")?.completed_day, today);
  }
  assert.ok(changed > 20, `the materials built something in ${changed} cases`);
});

test("a backfill stamped inside the counted past arrives after the last input, not inside it", () => {
  const counts: Counts = { ...big, turns: 8, working_seconds: 3600, sessions: 1 };
  const stamp = (day: string) => dayNumber(day) * 86_400_000 + 43_200_000;
  const old: Ledger = {
    schema_version: 1, privacy: { containsText: false }, seed: 17, founded_day: "2026-10-01",
    hooks_first_connected_day: null,
    days: {
      "2026-10-01": { claude: counts },
      "2026-10-10": { claude: counts },
    },
    backfill: null,
  };
  const imported: Ledger = { ...clone(old), backfill: { imported_at: stamp("2026-10-05"), days: { "2020-01-01": { claude: counts } } } };
  for (const asOfDay of ["2026-10-04", "2026-10-09", "2026-10-10"]) {
    assert.deepEqual(grow(17, imported, EMPTY_CHOICES, { asOfDay }), grow(17, old, EMPTY_CHOICES, { asOfDay }), asOfDay);
  }
  const w = grow(17, imported, EMPTY_CHOICES);
  assert.equal(w.as_of_day, "2026-10-11");
  assert.equal(w.structures.find((s) => s.id === "founders_stone")?.completed_day, "2026-10-11");
});

// The pages call grow() without a day, so the world stands at the last activity until something new is counted.
test("an import after quiet days makes nothing look worse, as the pages show it", () => {
  let hadStreak = 0;
  for (let i = 0; i < 1000; i++) {
    const c = genCase(0x1ed, i);
    const old = { ...clone(c.ledger), backfill: null };
    const before = grow(c.seed, old, c.choices);
    const counts = { ...big, turns: 12, working_seconds: 9000, sessions: 2 };
    const day = dayNumber(before.as_of_day) + (i % 15);
    const after = grow(c.seed, { ...old, backfill: { imported_at: day * 86_400_000 + 43_200_000, days: { "2020-01-01": { claude: counts } } } }, c.choices);
    assert.deepEqual(after.stats, before.stats, `case ${i}`);
    // The new seeds may pay for one that was chosen that day.
    for (const d of before.decorations) assert.deepEqual(after.decorations.find((x) => x.id === d.id), d, `case ${i}: ${d.id}`);
    assert.deepEqual(after.milestones, before.milestones, `case ${i}`);
    for (const s of before.structures) {
      const now = after.structures.find((x) => x.id === s.id)!;
      if (s.status === "complete") assert.deepEqual(now, s, `case ${i}: ${s.id}`);
      assert.ok(now.progress >= s.progress && now.stage >= s.stage, `case ${i}: ${s.id}`);
      if (s.status === "building") assert.ok(now.status === "building" || now.status === "complete", `case ${i}: ${s.id} is ${now.status}`);
    }
    if (before.stats.streak_days > 0 && i % 15 > 3) hadStreak++;
  }
  assert.ok(hadStreak > 50, `${hadStreak} islands had a streak and quiet days`);
});
