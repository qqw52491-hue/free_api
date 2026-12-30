import assert from "node:assert/strict";

// Only read the enabled catalog. Never launch a run or depend on a particular
// provider, model ID or a fixed set of tiers. Restore the original preferences.
const storageKey = "free-api.agent.model-routing.v1";
const slots = ["pro", "flash", "vision"];
const chip = ".agent-panel-frame .model-chip";
const pane = ".model-routing-popover";
let original;

async function reload() {
  // Embedded WebKit can acknowledge refresh before the previous DOM is torn down.
  await browser.execute(() => { window.leavingPolicyTest = true; });
  await browser.refresh();
  await browser.waitUntil(() => browser.execute(s =>
    !window.leavingPolicyTest && !!document.querySelector(s), chip));
}

async function openPicker() {
  await browser.waitUntil(() => browser.execute(s => !!document.querySelector(s), chip));
  await browser.execute(s => document.querySelector(s).click(), chip);
  await browser.waitUntil(() => browser.execute(
    s => document.querySelectorAll(s + " .route-controls .model-select-trigger").length === 3, pane,
  ));
}

async function readPickers() {
  return browser.execute((root, roles) => roles.map(role => {
    const row = document.querySelector(root + " ." + role + "-tier");
    const select = row.querySelector(".effort-segmented-wrap select");
    const buttons = [...row.querySelectorAll(".effort-step-btn")];
    return {
      choices: select ? [...select.options].map(item => item.value) : buttons.map(button => button.title),
      selected: select?.value ?? buttons.find(button => button.classList.contains("active"))?.title ?? "auto",
    };
  }), pane, slots);
}

describe("Agent 各模型的自定义档位", () => {
  after(async () => {
    if (original === undefined) return;
    await browser.execute((key, value) => {
      if (value === null) localStorage.removeItem(key);
      else localStorage.setItem(key, value);
    }, storageKey, original);
  });

  it("按实际模型显示各槽位的选项，刷新后保留自定义档位名", async () => {
    await browser.waitUntil(() => browser.execute(s => !!document.querySelector(s), chip));
    const models = await browser.executeAsync(async done => {
      try {
        const rows = await window.__TAURI__.core.invoke("get_all_models_with_platform");
        done(rows.map(({ id, effort_tiers }) => ({ id, tiers: effort_tiers })));
      } catch (e) {
        done({ failure: String(e) });
      }
    });
    assert.ok(Array.isArray(models), models.failure);
    if (!models.length) {
      await openPicker();
      assert.deepEqual(await readPickers(), slots.map(() => ({ choices: [], selected: "auto" })));
      return;
    }
    const configurable = models.filter(m => m.tiers.length > 1);
    const pro = configurable[0] ?? models[0];
    const flash = configurable[1] ?? pro;
    const vision = models.find(m => m.tiers.length === 1) ?? configurable[2] ?? pro;
    const selected = [pro, flash, vision];
    const preferences = { reasoning_effort_version: 2 };
    const expected = selected.map(({ id, tiers }, index) => {
      assert.equal(tiers[0], "auto");
      assert.equal(new Set(tiers).size, tiers.length);
      assert(!tiers.includes("default"));
      preferences[slots[index]] = id;
      preferences[slots[index] + "_reasoning_effort"] = "auto";
      return { choices: tiers.length > 1 ? tiers : [], selected: tiers[(index + 1) % tiers.length] };
    });
    original = await browser.execute((key, next) => {
      const stored = localStorage.getItem(key);
      localStorage.setItem(key, JSON.stringify({ ...JSON.parse(stored || "{}"), ...next }));
      return stored;
    }, storageKey, preferences);
    await reload();
    await openPicker();
    await browser.waitUntil(async () => {
      const actual = await readPickers();
      return actual.every((row, i) => row.choices.length === expected[i].choices.length);
    });
    assert.deepEqual(await readPickers(), expected.map(row => ({ ...row, selected: "auto" })));

    for (const [i, role] of slots.entries()) {
      if (!expected[i].choices.length) continue;
      await browser.execute((root, slot, choice) => {
        const row = document.querySelector(root + " ." + slot + "-tier");
        const select = row.querySelector(".effort-segmented-wrap select");
        if (select) {
          select.value = choice;
          select.dispatchEvent(new Event("change", { bubbles: true }));
        } else {
          [...row.querySelectorAll(".effort-step-btn")].find(b => b.title === choice).click();
        }
      }, pane, role, expected[i].selected);
    }
    assert.deepEqual(await readPickers(), expected);
    const stored = await browser.execute((key, roles) => {
      const routing = JSON.parse(localStorage.getItem(key));
      return roles.map(role => routing[role + "_reasoning_effort"]);
    }, storageKey, slots);
    assert.deepEqual(stored, expected.map(row => row.selected));
    await reload();
    await openPicker();
    await browser.waitUntil(async () => (await readPickers()).every((row, i) =>
      row.choices.length === expected[i].choices.length));
    assert.deepEqual(await readPickers(), expected);
  });
});
