// Host-owned preload for `node --test`. A test file that calls process.exit() ends with
// status 0, and Node then reports the file as passed without the tests that were left.
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const { isMainThread } = require("node:worker_threads");

// Node emits `beforeExit` only when nothing is left to do.
let finished = false;
if (process.env.NODE_TEST_CONTEXT && isMainThread) {
  process.on("beforeExit", () => (finished = true));
  // A later beforeExit listener can force termination while tests are pending.
  const exit = process.exit;
  process.exit = function (...args) {
    finished = false;
    return exit.apply(this, args);
  };
  process.on("exit", () => {
    const file = process.argv[1];
    if (finished || !file) return;
    // Other scripts can end as they like.
    const tests =
      process.moduleLoadList?.includes(
        "NativeModule internal/test_runner/harness",
      ) || fs.readFileSync(file, "utf8").includes("node:test");
    // The reporter reads the files that its own process started.
    const mark = `${process.ppid}-${process.pid}.early`;
    if (tests) fs.writeFileSync(path.join(__dirname, mark), file);
  });
}
