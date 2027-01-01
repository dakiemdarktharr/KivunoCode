// The CLI expands glob syntax even in explicit filenames and skips dotfiles.
// Pass literal paths to the same test runner, including for large suites.
import fs from "node:fs";
import path from "node:path";
import { run } from "node:test";
import report from "./node_reporter.mjs";

const [, , folder, destination] = process.argv;
const files = [];
function collect(dir) {
  for (const item of fs.readdirSync(dir, { withFileTypes: true })) {
    const file = path.join(dir, item.name);
    if (item.isSymbolicLink()) throw new Error("Linked test path: " + file);
    if (item.isDirectory()) collect(file);
    else if (item.isFile() && /\.(?:js|cjs|mjs)$/.test(item.name)) files.push(file);
  }
}
collect(fs.realpathSync.native(folder));
const events = files.length ? run({ files: files.sort() }) : [];
// A missing final summary must not turn partial results into a success.
let passed = false;
async function* checked() {
  for await (const event of events) {
    if (event.type === "test:summary" && !event.data.file)
      passed = event.data.success;
    yield event;
  }
}
for await (const result of report(checked()))
  fs.writeFileSync(destination, result, { flag: "wx" });
if (!passed) process.exitCode = 1;
