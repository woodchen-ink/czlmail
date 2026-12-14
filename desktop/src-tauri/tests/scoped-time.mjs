// Run a fresh Go and headless Rust process in each timezone. No desktop build.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { test } from "node:test";

const { CZLMAIL_SCOPED_TIME_TEST: rust, CZLMAIL_TIME_ORACLE: go } = process.env;
assert.ok(rust && go, "set paths to the headless Rust lib-test binary and Go time oracle");

function run(path, args, tz, input) {
  const result = spawnSync(path, args, { input, encoding: "utf8", env: { ...process.env, TZ: tz } });
  assert.equal(result.status, 0, [result.error, result.stderr, result.stdout].filter(Boolean).join("\n"));
  return result.stdout;
}

for (const tz of ["UTC", "Asia/Kathmandu", "America/New_York", "America/Sao_Paulo", "Pacific/Apia"]) {
  test("old/new scoped timestamps, order and date bounds: " + tz, () => {
    const oracle = run(go, ["--scoped-fixtures"], tz);
    assert.equal(JSON.parse(oracle).length, 10);
    const actual = run(rust, ["--ignored", "--exact", "scoped_time_test::compare_scoped_timezone"], tz, oracle);
    assert.match(actual, /1 passed; 0 failed/);
  });
}
