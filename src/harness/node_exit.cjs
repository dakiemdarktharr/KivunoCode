// Host-owned preload for `node --test`. A test file that calls process.exit() ends with
// status 0, and Node then reports the file as passed without the tests that were left.
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const { isMainThread } = require("node:worker_threads");

// A file can exit before it loads node:test. Ignore mentions in comments,
// but keep quoted module names and comment delimiters inside strings.
function mentionsTests(source) {
  if (!source.includes("node:test")) return false;
  const comments = /\/\/[^\r\n\u2028\u2029]*|\/\*[\s\S]*?\*\//;
  const strings = /"(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*'/;
  // Accept simple interpolations. Nested templates and expressions with
  // ambiguous delimiters still take the conservative path below.
  const templates = /\x60(?:\\[\s\S]|[^\x60\\$]|\$(?!\{)|\$\{[^{}'"\\/\x60]*\})*\x60/;
  // Distinguish common regex literals and division from comments.
  const pattern = /[=(:,;]\s*\/(?![/*])(?:\\.|[^\[\\/\r\n]|\[(?:\\.|[^\]\\\r\n])*\])+\//;
  // A variable or closing bracket can end an operand. A keyword such as "return" can
  // introduce a regex instead, so keep the conservative fallback there.
  // Only classify a parenthesized expression in an assignment. A bare
  // closing parenthesis can also end an if condition before a regex.
  const division = /(?:[\d\]]|\b[\w$]+|=\s*\([\w$.\s+*%-]+\))\s*\/(?![/*])/;
  const beforeExpression = /^(?:return|throw|yield|await|case|delete|void|typeof|new|in|of|instanceof|extends|default|else|do|break|continue|debugger)\b/;
  const tokens = new RegExp(
    [comments, strings, templates, pattern, division, /node:test|[\/\x60]/]
      .map((part) => part.source)
      .join("|"),
    "g",
  );
  for (const match of source.matchAll(tokens)) {
    const token = match[0];
    // A slash might open a regular expression, and templates can nest.
    // Preserve the conservative check where comment boundaries are unclear.
    if (token.length === 1 || beforeExpression.test(token))
      return source.includes("node:test", match.index);
    if (!token.startsWith("/") && token.includes("node:test")) return true;
  }
  return false;
}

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
      ) || mentionsTests(fs.readFileSync(file, "utf8"));
    // The reporter reads the files that its own process started.
    const mark = `${process.ppid}-${process.pid}.early`;
    if (tests) fs.writeFileSync(path.join(__dirname, mark), file);
  });
}
