// @ts-check
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import { aboutText } from "../src/js/about.js";
import { setStrings } from "../src/js/i18n.js";

setStrings("en", JSON.parse(readFileSync(new URL("../src/locales/en.json", import.meta.url), "utf8")));

test("the copied details name the versions and the system", () => {
  assert.equal(
    aboutText({ app: "0.0.2", daemon: "0.0.1", system: "Windows 11 (10.0.26200) · x64" }),
    "App: 0.0.2\nDaemon: 0.0.1\nSystem: Windows 11 (10.0.26200) · x64",
  );
});

test("without a connection the daemon has no version", () => {
  assert.equal(aboutText({ app: "0.0.1", daemon: null, system: "Ubuntu 24.4.0 · ARM64" }).split("\n")[1], "Daemon: Not connected");
});
