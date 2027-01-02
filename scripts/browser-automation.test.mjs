import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const source = readFileSync(new URL('../crates/app/src/features/browser/automation.js', import.meta.url), 'utf8');

function page(target) {
  const context = vm.createContext({
    innerWidth: 800, innerHeight: 600, location: { href: 'old' },
    document: { title: 'Old', querySelector: () => target, scrollingElement: target,
      addEventListener() {}, removeEventListener() {} },
    addEventListener() {}, removeEventListener() {},
    MouseEvent: class {}, PointerEvent: class {}, setTimeout: resolve => resolve(),
  });
  context.window = context;
  vm.runInContext(source, context);
  return context;
}

test('scroll uses only the visible intersection without changing the scroll', async () => {
  for (const [box, expected] of [
    [[0, 0, 800, 3000], [400, 300, 800, 600]],
    [[-200, 500, 300, 400], [50, 550, 800, 600]],
    [[800, 0, 100, 100], undefined],
    [null, [400, 300, 800, 600]],
  ]) {
    const calls = [];
    const browser = page({
      getBoundingClientRect() {
        const [left, top, width, height] = box;
        return { left, top, width, height, right: left + width, bottom: top + height };
      },
      scrollBy({ top }) { calls.push(top); },
    }).__gentleBrowser;
    const start = browser.run('g1', 'act', ['scroll', box && { css: 'html' }, null, 123]);
    await new Promise(setImmediate);
    assert.deepEqual(JSON.parse(browser.take('g1')), { ok: { done: true, url: 'old', title: 'Old' } });
    assert.deepEqual(calls, [123]);
    assert.deepEqual(JSON.parse(start).hotspot, expected);
  }
});

test('a navigating click returns its own point before dispatch and only clicks once', async () => {
  let clicks = 0;
  let current = page({
    getBoundingClientRect: () => ({ left: 10, top: 20, width: 40, height: 20 }),
    scrollIntoView() {}, dispatchEvent() {},
    click() {
      clicks++;
      current = vm.createContext({}); // the next document has no operation to poll
    },
  });
  const start = current.__gentleBrowser.run('g2', 'act', ['click', { css: 'a' }, null, null]);
  assert.equal(clicks, 0);
  await Promise.resolve();
  assert.equal(clicks, 1);
  assert.equal(current.__gentleBrowser, undefined);
  assert.deepEqual(JSON.parse(start), { started: 'g2', hotspot: [30, 30, 800, 600] });
});
