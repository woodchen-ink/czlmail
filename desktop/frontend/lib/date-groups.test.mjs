import test from "node:test";
import assert from "node:assert/strict";

process.env.TZ = "Europe/Prague";

const { dateGroupOf, dateGroups } = await import("./date-groups.ts");

// Wednesday 16.12.2026 13:00; the week started on Monday 14.12.
const now = new Date(2026, 11, 16, 13, 0);
const at = (d, h = 10) => new Date(2026, 11, d, h, 0);

test("Outlook's groups for the days around now", () => {
  assert.equal(dateGroupOf(at(16, 0), now), "today");
  assert.equal(dateGroupOf(at(17, 9), now), "future");
  assert.equal(dateGroupOf(at(15, 23), now), "yesterday");
  assert.equal(dateGroupOf(at(14), now), "weekday:1");
  assert.equal(dateGroupOf(at(13), now), "lastWeek");
  assert.equal(dateGroupOf(at(7, 0), now), "lastWeek");
  assert.equal(dateGroupOf(at(6), now), "twoWeeksAgo");
  assert.equal(dateGroupOf(at(1), now), "twoWeeksAgo");
  assert.equal(dateGroupOf(new Date(2026, 10, 29), now), "threeWeeksAgo");
  assert.equal(dateGroupOf(new Date(2026, 10, 22), now), "lastMonth");
  assert.equal(dateGroupOf(new Date(2026, 9, 31), now), "older");
  assert.equal(dateGroupOf("not a date", now), "older");
});

test("earlier this month once three weeks no longer reach its start", () => {
  const late = new Date(2026, 11, 30, 12, 0); // Wednesday, week from 28.12.
  assert.equal(dateGroupOf(new Date(2026, 11, 6), late), "earlierThisMonth");
  assert.equal(dateGroupOf(new Date(2026, 10, 30), late), "lastMonth");
});

test("on Monday yesterday is Sunday and last week starts a week earlier", () => {
  const monday = new Date(2026, 11, 14, 8, 0);
  assert.equal(dateGroupOf(new Date(2026, 11, 13, 20), monday), "yesterday");
  assert.equal(dateGroupOf(new Date(2026, 11, 12, 20), monday), "lastWeek");
  assert.equal(dateGroupOf(new Date(2026, 11, 7, 1), monday), "lastWeek");
});

test("only the pinned rows at the top form their own group", () => {
  const rows = [
    { d: at(1), p: true },
    { d: at(16), p: false },
    { d: at(15), p: true },
  ];
  assert.deepEqual(
    dateGroups(rows, (r) => r.d.toISOString(), (r) => r.p, now),
    ["pinned", "today", "yesterday"],
  );
});
