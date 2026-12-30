// Run with node --test scripts/browser-automation.test.mjs
// What the app's page script reports, run in a bare context: no browser.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const script = readFileSync(
  new URL("../crates/app/src/features/browser/automation.js", import.meta.url),
  "utf8",
);

// Load the page script in a page whose document is at `readyState`, run one
// operation `name` and give its answer back.
async function run(name, readyState) {
  const page = {
    document: { title: "T", readyState },
    location: { href: "https://example.test/" },
  };
  page.window = page;
  vm.runInNewContext(script, page);
  assert.equal(page.__gentleBrowser.run("g1", name, []), "started");
  await new Promise((resolve) => setImmediate(resolve));
  return page.__gentleBrowser;
}

test("a page counts as loaded once its document is parsed, not once it is complete", async () => {
  const states = {};
  for (const readyState of ["loading", "interactive", "complete"]) {
    const browser = await run("state", readyState);
    states[readyState] = JSON.parse(browser.take("g1")).ok.loading;
  }
  assert.deepEqual(states, { loading: true, interactive: false, complete: false });
});

test("an operation's answer is read once", async () => {
  const browser = await run("state", "complete");
  assert.match(browser.take("g1"), /"loading":false/);
  assert.equal(browser.take("g1"), "");
});
