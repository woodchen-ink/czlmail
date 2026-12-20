import test from "node:test";
import assert from "node:assert/strict";

process.env.TZ = "Europe/Prague";

const { formatNumericDate, formatPartialDate, dateInputHint, parseDateText, parseTimeText, dateFieldOrder } = await import("./date-text.ts");

const d = new Date(1970, 8, 2, 14, 5);
const today = new Date(2026, 11, 17);

test("one numeric form per language, two-digit day and month", () => {
  assert.equal(formatNumericDate(d, "cs-CZ"), "02.09.1970");
  assert.equal(formatNumericDate(d, "cs-CZ", false), "02.09.");
  assert.equal(formatNumericDate(d, "en-US"), "09/02/1970");
  assert.equal(formatNumericDate(d, "en-US", false), "09/02");
  assert.equal(formatNumericDate(d, "ru-RU"), "02.09.1970");
  assert.equal(formatNumericDate(d, "zh-CN"), "1970-09-02");
  assert.equal(formatNumericDate(d, "zh-CN", false), "09-02");
});

test("contact dates with and without a year", () => {
  assert.equal(formatPartialDate("1970-09-02", "cs-CZ"), "02.09.1970");
  assert.equal(formatPartialDate("19700902", "cs-CZ"), "02.09.1970");
  assert.equal(formatPartialDate("1970-09-02T00:00:00Z", "en-US"), "09/02/1970");
  assert.equal(formatPartialDate("--09-02", "cs-CZ"), "02.09.");
  assert.equal(formatPartialDate("--02-29", "en-US"), "02/29");
  assert.equal(formatPartialDate("about 1970", "cs-CZ"), "about 1970");
  assert.equal(formatPartialDate("1970-02-31", "cs-CZ"), "1970-02-31");
});

test("placeholders follow the language", () => {
  assert.equal(dateInputHint("cs-CZ"), "dd.mm.rrrr");
  assert.equal(dateInputHint("en-US"), "mm/dd/yyyy");
  assert.equal(dateInputHint("ru-RU"), "дд.мм.гггг");
  assert.equal(dateInputHint("zh-CN"), "年-月-日");
  assert.deepEqual(dateFieldOrder("en-US"), ["month", "day", "year"]);
});

test("typed dates are read in the language's order", () => {
  const cs = (s, o = {}) => parseDateText(s, "cs-CZ", { today, ...o });
  assert.equal(cs("2.9.1970"), "1970-09-02");
  assert.equal(cs("2. 9. 1970"), "1970-09-02");
  assert.equal(cs("02.09.70"), "1970-09-02");
  assert.equal(cs("2.9.30"), "2030-09-02");
  // A birthday is never in the future.
  assert.equal(cs("2.9.30", { allowNoYear: true }), "1930-09-02");
  assert.equal(cs("2.9.26", { allowNoYear: true }), "2026-09-02");
  assert.equal(cs("2.9."), "2026-09-02");
  assert.equal(cs("2.9.", { allowNoYear: true }), "--09-02");
  assert.equal(cs("1970-09-02"), "1970-09-02");
  assert.equal(cs("--09-02", { allowNoYear: true }), "--09-02");
  assert.equal(cs(""), "");
  assert.equal(cs("31.2.2026"), null);
  assert.equal(cs("zítra"), null);
  assert.equal(cs("2.9.197"), null);
  assert.equal(parseDateText("9/2/1970", "en-US", { today }), "1970-09-02");
  assert.equal(parseDateText("02.09.1970", "ru-RU", { today }), "1970-09-02");
  assert.equal(parseDateText("1970年9月2日", "zh-CN", { today }), "1970-09-02");
  assert.equal(parseDateText("9-2", "zh-CN", { today }), "2026-09-02");
});

test("typed times are 24-hour", () => {
  assert.equal(parseTimeText("9"), "09:00");
  assert.equal(parseTimeText("930"), "09:30");
  assert.equal(parseTimeText("1430"), "14:30");
  assert.equal(parseTimeText("9:05"), "09:05");
  assert.equal(parseTimeText("9.30"), "09:30");
  assert.equal(parseTimeText("21 30"), "21:30");
  assert.equal(parseTimeText(""), "");
  assert.equal(parseTimeText("24:00"), null);
  assert.equal(parseTimeText("9:60"), null);
  assert.equal(parseTimeText("9 pm"), null);
});
