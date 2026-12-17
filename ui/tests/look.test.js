import { test } from "node:test";
import assert from "node:assert/strict";
import { SPRINGS, spring } from "../src/js/springs.js";
import { nextTheme, themeIcon } from "../src/js/theme.js";

test("springs end at 1; the spatial ones overshoot, the effects ones do not", () => {
  for (const [name, [z, k]] of Object.entries(SPRINGS)) {
    const s = spring(z, k);
    const points = s.easing.slice("linear(".length, -1).split(", ").map(Number);
    assert.equal(points[0], 0, name);
    assert.equal(points.at(-1), 1, name);
    assert.ok(s.ms > 50 && s.ms < 2000, `${name}: ${s.ms} ms`);
    assert.equal(Math.max(...points) > 1, z < 1, name);
  }
});

test("the theme toggle cycles system, light, dark", () => {
  assert.deepEqual(["system", "light", "dark"].map(nextTheme), ["light", "dark", "system"]);
  assert.deepEqual(["system", "light", "dark"].map(themeIcon), ["contrast", "light_mode", "dark_mode"]);
});
