import { test } from 'node:test';
import assert from 'node:assert/strict';

class Element {
  constructor(tag) { this.tag = tag; }
  dataset = {};
  children = [];
  attrs = {};
  className = '';
  get classList() { return { contains: (c) => this.className.split(' ').includes(c) }; }
  append(child) { this.children.push(child); }
  setAttribute(k, v) { this.attrs[k] = v; }
  addEventListener(type, fn) { this[type] = fn; }
  querySelector(sel) {
    for (const c of this.children) {
      if (c.classList.contains(sel.slice(1))) return c;
      const deep = c.querySelector(sel);
      if (deep) return deep;
    }
    return null;
  }
  get content() { return { firstChild: new Element('svg') }; }
}
globalThis.Node = Element;
globalThis.document = { createElement: (t) => new Element(t), createElementNS: (_, t) => new Element(t), createTextNode: () => new Element('text') };
globalThis.location = { search: '', pathname: '/popover.html' };

const AGENT = { id: 'a1', tool: 'claude', host: 'cli', ordinal: 1, parent: null, state: 'needs_you', reason: 'permission', confidence: 'exact', since: 1000, started_at: 0 };

test('a row leads to the app its agent runs in, until that app has quit', async () => {
  let running = { a1: 'Terminal' };
  const went = [];
  const invoke = async (cmd, args) => {
    if (cmd === 'bh_agent_apps') return running;
    if (cmd === 'bh_go_to_agent') { went.push(args.agent); return args.agent in running; }
    throw 'unknown command';
  };
  globalThis.window = { __TAURI__: { core: { invoke }, event: { listen: async () => () => {} } } };
  const { agentRow, makeApps } = await import('../../src/ui/views.js');
  let renders = 0;
  const apps = makeApps(() => { renders++; });
  const row = (agent = AGENT) => agentRow(agent, { settings: {}, counts: {}, now: 5000, apps });
  assert.equal(row().querySelector('.go-btn'), null, 'nothing is offered before the core has answered');

  await apps.refresh();
  await apps.refresh();
  assert.equal(renders, 1, 'the same answer draws nothing again');
  const button = row().querySelector('.go-btn');
  assert.equal(button.attrs['aria-label'], 'Go to Terminal, Claude Code');
  assert.equal(button.attrs['aria-hidden'], undefined, 'screen readers reach it');
  assert.equal(row({ ...AGENT, id: 'other' }).querySelector('.go-btn'), null);

  await button.click();
  assert.deepEqual(went, ['a1']);
  assert.equal(renders, 1);

  running = {};
  await button.click();
  assert.equal(renders, 2);
  assert.equal(row().querySelector('.go-btn'), null, 'the app has quit');
});
