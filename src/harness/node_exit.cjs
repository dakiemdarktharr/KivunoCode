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
  const condition = /^(?:if|while|for|with|switch|catch|await)$/;
  const beforeExpression = /^(?:return|throw|yield|await|case|delete|void|typeof|new|in|of|instanceof|extends|default|else|do|break|continue|debugger|if|while|for|with|switch|catch)$/;
  const literal = [strings, templates, pattern].map((part) => part.source).join("|");
  const tokens = new RegExp(
    [comments.source, `(?<literal>${literal})`, /node:test|\+\+|--|[\w$]+|\S/.source].join("|"),
    "g",
  );
  // Remember calls and grouped expressions through nested arguments and
  // comments. A closing control condition (if, while, ...) can precede a
  // regex instead of division, so keep the conservative fallback there.
  const parens = [];
  let previous = "",
    end = 0,
    operand = false;
  for (const match of source.matchAll(tokens)) {
    const token = match[0];
    if (token.startsWith("//") || token.startsWith("/*")) continue;
    if (token.includes("node:test")) return true;
    if (token === "\x60" || (token === "/" && !operand))
      return source.includes("node:test", match.index);
    // The regex token can include the opening parenthesis.
    if (token.startsWith("(")) parens.push(!condition.test(previous));
    if (token === ")") operand = parens.pop() === true;
    else if (token === "++" || token === "--") {
      // Postfix operators cannot cross a line terminator.
      operand = operand && !/[\r\n\u2028\u2029]/.test(source.slice(end, match.index));
    } else {
      operand =
        !!match.groups.literal ||
        token === "]" ||
        (/^[\w$]+$/.test(token) && !beforeExpression.test(token));
    }
    previous = token;
    end = match.index + token.length;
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
