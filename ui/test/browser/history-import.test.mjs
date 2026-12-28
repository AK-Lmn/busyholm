// The opt-in history import on the pages: off until the user says yes, stoppable, done once, and shown as counts.
import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { start, axe, DEFAULT_SETTINGS, CONNECT } from '../harness.mjs';
import { DEMO_WORLD_INPUTS, SCENARIOS } from '../../src/ui/scenarios.js';

let h;
before(async () => { h = await start(); });
after(async () => { await h.close(); });

const counts = { turns: 1200, interrupted_turns: 0, sessions: 40, working_seconds: 90000, needs_you: 0, errors: 0, recovered: 0, limit_hits: 0, subagent_turns: 0 };
const world = structuredClone(DEMO_WORLD_INPUTS);
world.ledger.backfill = null;
const imported = structuredClone(world);
imported.ledger.backfill = { imported_at: 1791806400000, days: { '2026-09-20': { claude: counts }, '2026-09-21': { codex: { ...counts, turns: 34 } } } };
const TEXT = '2 days, 1,234 finished turns, 80 sessions, 50 hours of work';
const on = { ...DEFAULT_SETTINGS, privacy: { ...DEFAULT_SETTINGS.privacy, history_backfill: true } };

async function open(page, init) {
  const p = await h.page({ settings: DEFAULT_SETTINGS, connect: CONNECT, worldInputs: world, surface: page, ...init }, { viewport: { width: 560, height: 900 } });
  await p.goto(h.base + page + '.html');
  return p;
}
const saves = (p) => p.evaluate(() => window.__fake.calls.filter((c) => c.cmd === 'bh_set_settings').map((c) => c.args.settings.privacy.history_backfill));
const says = (p, text) => p.waitForFunction((t) => document.getElementById('c-privacy-history_backfill-d').textContent.includes(t), text);
const SWITCH = '#c-privacy-history_backfill';

test('Settings: off at first, says what it reads, shows how far it is, stops, and is done once', async () => {
  const p = await open('settings');
  await says(p, 'Reads the Claude Code and Codex logs of the 30 days');
  assert.equal(await p.isChecked(SWITCH), false);
  assert.equal(await p.isEnabled(SWITCH), true);
  await p.click(SWITCH);
  await p.waitForFunction(() => window.__bhSettings.saved.privacy.history_backfill);
  await p.evaluate(() => window.__fake.emit('bh:history', { state: 'reading', done: 1200, total: 8000 }));
  await says(p, 'Reading in the background. 1,200 of 8,000 logs so far.');
  await p.click(SWITCH);
  await p.waitForFunction(() => !window.__bhSettings.saved.privacy.history_backfill);
  assert.deepEqual(await saves(p), [true, false]);
  await p.evaluate(() => window.__fake.emit('bh:history', { state: 'nothing' }));
  await says(p, 'nothing was added');
  await p.evaluate(() => window.__fake.emit('bh:history', { state: 'nothing', unread: 1 }));
  await says(p, 'No finished turn was found in the logs that could be read, so nothing was added. 1 log could not be read. Switch it on to try again.');
  await p.evaluate(() => window.__fake.emit('bh:history', { state: 'failed' }));
  await says(p, 'did not finish');
  await p.evaluate((w) => window.__fake.emit('bh:world-inputs', w), imported);
  await says(p, TEXT);
  await p.evaluate(() => window.__fake.emit('bh:history', { state: 'done', unread: 0 }));
  assert.doesNotMatch(await p.textContent('#c-privacy-history_backfill-d'), /could not be read/);
  await p.evaluate(() => window.__fake.emit('bh:history', { state: 'done', unread: 2 }));
  await says(p, TEXT + " are on the Founders' Stone. 2 logs could not be read.");
  assert.equal(await p.isDisabled(SWITCH), true, 'what stands on the island is never taken away');
  assert.equal(await p.isChecked(SWITCH), true);
  assert.deepEqual(await axe(p), []);
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});

test('Onboarding: the box is empty, and only a tick starts the import', async () => {
  for (const tick of [false, true]) {
    const p = await open('onboarding', { onboarded: false });
    const at = () => p.evaluate(() => document.documentElement.dataset.obStep);
    await p.waitForFunction(() => document.documentElement.dataset.obStep === 'welcome');
    for (let i = 0; i < 8 && (await at()) !== 'backfill'; i++) {
      const was = await at();
      await p.click('#ob-next');
      await p.waitForFunction((w) => document.documentElement.dataset.obStep !== w, was);
    }
    assert.equal(await p.isChecked('#ob-backfill'), false);
    assert.deepEqual(await axe(p), []);
    if (tick) await p.check('#ob-backfill');
    await p.click('#ob-next');
    await p.waitForFunction(() => document.documentElement.dataset.obStep === 'strip');
    assert.equal((await saves(p)).at(-1) ?? false, tick);
    assert.deepEqual(p.errors, []);
    await p.ctx.close();
  }
});

test('Onboarding: a save that fails is said, and nothing is asked when neither agent is there', async () => {
  const p = await open('onboarding', { onboarded: false });
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'welcome');
  for (let i = 0; i < 8 && (await p.evaluate(() => document.documentElement.dataset.obStep)) !== 'backfill'; i++) {
    await p.click('#ob-next');
    await p.waitForTimeout(250);
  }
  await p.check('#ob-backfill');
  await p.evaluate(() => window.__fake.reject('The disk is full.'));
  await p.click('#ob-next');
  await p.waitForSelector('#ob-backfill-error:not([hidden])');
  assert.equal(await p.evaluate(() => document.documentElement.dataset.obStep), 'backfill');
  await p.ctx.close();

  const none = { ...CONNECT, parts: CONNECT.parts.map((x) => ({ ...x, available: false })) };
  const q = await open('onboarding', { onboarded: false, connect: none });
  await q.waitForFunction(() => document.documentElement.dataset.obStep === 'welcome');
  const seen = [];
  for (let i = 0; i < 8 && seen.at(-1) !== 'done'; i++) {
    await q.click('#ob-next');
    await q.waitForTimeout(250);
    seen.push(await q.evaluate(() => document.documentElement.dataset.obStep));
  }
  assert.ok(seen.includes('done') && !seen.includes('backfill'), seen.join());
  await q.ctx.close();
});

test('Onboarding: only on macOS the bell and the waiting residents take clicks', async () => {
  for (const [os, text] of [['macos', 'Clicks pass through, except on the bell and the residents that wait for you.'], ['windows', 'Clicks pass through.'], ['linux', 'Clicks pass through.']]) {
    const p = await open('onboarding', { onboarded: false, os });
    await p.waitForFunction(() => document.documentElement.dataset.obStep === 'welcome');
    for (let i = 0; i < 8 && (await p.evaluate(() => document.documentElement.dataset.obStep)) !== 'strip'; i++) {
      await p.click('#ob-next');
      await p.waitForTimeout(250);
    }
    assert.equal(await p.evaluate(() => document.querySelector('input[name="layer"][value="on_top"]').parentElement.querySelector('small').innerText), 'Recommended. ' + text, os);
    await p.ctx.close();
  }
});

test('Details shows the counts of the stone, and nothing without one', async () => {
  const snapshot = { ...SCENARIOS.one, demo: false };
  const p = await open('details', { snapshot, worldInputs: imported, settings: on });
  await p.waitForSelector('#stone:not([hidden])');
  assert.equal((await p.textContent('#stone')).replace("Founders' Stone", ''), TEXT);
  assert.deepEqual(await axe(p), []);
  await p.ctx.close();
  const q = await open('details', { snapshot });
  await q.waitForSelector('#holm-section:not([hidden])');
  assert.equal(await q.isHidden('#stone'), true);
  await q.ctx.close();
});
