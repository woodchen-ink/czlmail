import test from "node:test";
import assert from "node:assert/strict";

// The user of these tests lives in Prague; the parser reads times without a zone in the local one.
process.env.TZ = "Europe/Prague";

const { findEvent, findEventInIcs } = await import("./meeting-parse.ts");

const sent = new Date(2026, 11, 7, 15, 0); // Monday 7.12.2026 15:00
const pad = (n) => String(n).padStart(2, "0");
const local = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
const find = (subject, text, sender) => findEvent({ subject, text, sentAt: sent, sender });

test("Outlook's example stays 15:00 in Prague (Outlook showed 8:00)", () => {
  const e = find(
    "Reminder: 45 Min meeting with Example Golf Resort with Anna Berg at 15:00 (Europe/Prague) on December 9, 2026",
    "Hi there,\n\nThis is a friendly reminder that your 45 Min meeting with Example Golf Resort with Anna Berg is at 15:00 (Europe/Prague) on December 9, 2026.\n\nLocation: Example Golf Resort, Main Street 1",
    "Anna Berg",
  );
  assert.ok(e);
  assert.equal(local(e.start), "2026-12-09 15:00");
  assert.equal(local(e.end), "2026-12-09 15:45");
  assert.equal(e.timeZone, "");
  assert.equal(e.sourceTime, "");
  assert.equal(e.title, "45 Min meeting with Example Golf Resort with Anna Berg");
  assert.equal(e.location, "Example Golf Resort, Main Street 1");
  assert.deepEqual(e.people, ["Anna Berg"]);
});

test("Czech: next Wednesday, a time with h, a length and a place", () => {
  const e = find(
    "Schůzka k projektu",
    "Ahoj,\nco kdybychom se sešli příští středu v 10 h u nás? Počítej asi s 1,5 hodiny.\nMísto: Hlavní 12, Ostrava\nJana",
    "Jana Nováková",
  );
  assert.ok(e);
  assert.equal(local(e.start), "2026-12-16 10:00");
  assert.equal(local(e.end), "2026-12-16 11:30");
  assert.equal(e.location, "Hlavní 12, Ostrava");
});

test("Czech dates with and without spaces, ranges and Teams links", () => {
  let e = find("Porada", "Navrhuji 12. 12. od 14:30 do 16:00 na Teams: https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc/0?context=x");
  assert.equal(local(e.start), "2026-12-12 14:30");
  assert.equal(local(e.end), "2026-12-12 16:00");
  assert.match(e.virtualLocation, /^https:\/\/teams\.microsoft\.com\/l\/meetup-join\//);

  e = find("Oběd", "Co zítra oběd ve 12:00?");
  assert.equal(local(e.start), "2026-12-08 12:00");

  e = find("Školení", "Školení proběhne 9. ledna 2027 9.00–12.00 v zasedačce.");
  assert.equal(local(e.start), "2027-01-09 09:00");
  assert.equal(local(e.end), "2027-01-09 12:00");

  // No year: the nearest one after the message, so January is next year.
  e = find("Kontrola", "Kontrola auta 14.1. v 8:30.");
  assert.equal(local(e.start), "2027-01-14 08:30");
});

test("English and German, with time zones", () => {
  let e = find("Quick call", "Hi, can we do a call on Dec 10 at 9:00 AM EST? Zoom: https://zoom.us/j/1234567890");
  assert.equal(local(e.start), "2026-12-10 15:00");
  assert.equal(e.timeZone, "America/New_York");
  assert.equal(e.sourceTime, "09:00 EST");
  assert.equal(e.virtualLocation, "https://zoom.us/j/1234567890");

  e = find("Interview", "Wednesday, December 9, 2026 3:00 PM - 3:30 PM (UTC+01:00) Amsterdam, Berlin, Bern, Rome");
  assert.equal(local(e.start), "2026-12-09 15:00");
  assert.equal(local(e.end), "2026-12-09 15:30");
  assert.equal(e.sourceTime, "");

  e = find("Webinar", "Join us on 12/15/2026 from 10 to 11 am PST.");
  assert.equal(local(e.start), "2026-12-15 19:00");
  assert.equal(local(e.end), "2026-12-15 20:00");

  e = find("Einladung", "Treffen am Montag um 15 Uhr in Berlin.");
  assert.equal(local(e.start), "2026-12-14 15:00");

  e = find("Termin", "Besprechung am 10. Dezember 2026 von 9:00 bis 10:30 Uhr. Ort: Raum 4");
  assert.equal(local(e.start), "2026-12-10 09:00");
  assert.equal(local(e.end), "2026-12-10 10:30");
  assert.equal(e.location, "Raum 4");
});

test("A whole-day event needs the subject and a meeting word", () => {
  const e = find("Konference 3. září", "Těšíme se na vás na konferenci.");
  assert.ok(e?.allDay);
  assert.equal(local(e.start), "2027-09-03 00:00");
  assert.equal(find("Info", "Konference 3. září v Praze"), null);
});

test("Nothing for invoices, newsletters, history and plain notes", () => {
  for (const [subject, body] of [
    ["Faktura 2026-1234", "Dobrý den, v příloze zasíláme fakturu splatnou 21.12.2026 ve 23:59."],
    ["Prosincové akce", "Akce prosinec: 10.12. sleva 20 %, 15.12. sleva 30 %. Otevírací doba po–pá 9–17 h, so 9–12 h."],
    ["Ahoj", "Díky za info, posílám přílohu."],
    ["Your receipt from Apple", "Total 12.99 EUR, order date 5 December 2026 10:12"],
    ["Zápis", "Na schůzce 1.12. v 10:00 jsme se dohodli na dalším postupu."],
    ["Re: dotaz", "Jasně.\n\nOn Mon, Dec 7, 2026 at 10:00 AM Jana wrote:\n> sejdeme se 9.12. v 15:00?"],
  ]) {
    assert.equal(find(subject, body), null, subject);
  }
});

test("Chinese dates, times and words", () => {
  let e = find("会议通知", "各位好，明天下午3点在3号会议室开会，大约1个小时。\n地点：3号会议室");
  assert.equal(local(e.start), "2026-12-08 15:00");
  assert.equal(local(e.end), "2026-12-08 16:00");
  assert.equal(e.location, "3号会议室");

  e = find("回复：面试安排", "您好，面试时间定在2026年12月10日上午9:30-10:30，北京时间。参会人员：王伟、李娜");
  assert.equal(local(e.start), "2026-12-10 02:30");
  assert.equal(e.timeZone, "Asia/Shanghai");
  assert.equal(e.sourceTime, "09:30 Asia/Shanghai");
  assert.equal(e.title, "面试安排");
  assert.deepEqual(e.people, ["王伟", "李娜"]);

  e = find("聚餐", "下周三晚上7点半一起聚餐吧");
  assert.equal(local(e.start), "2026-12-16 19:30");

  assert.equal(find("发票", "发票付款截止12月20日下午5点。"), null);
});

test("Calendar files the server cannot read", () => {
  const ics = (lines) => ["BEGIN:VCALENDAR", "METHOD:REQUEST", "BEGIN:VEVENT", ...lines, "END:VEVENT", "END:VCALENDAR"].join("\r\n");

  let e = findEventInIcs(
    ics([
      "UID:abc@example.com",
      "SUMMARY:45 Min meeting with Example Golf Resort",
      "DTSTART;TZID=Europe/Prague:20261202T150000",
      "DTEND;TZID=Europe/Prague:20261202T154500",
      "LOCATION:Example Golf Resort\\, Main Street 1",
      "ORGANIZER;CN=Anna Berg:mailto:anna@example.com",
      "ATTENDEE;CN=Me:mailto:me@example.com",
      "DESCRIPTION:Join: https://meet.google.com/abc-defg-hij\\nSee you",
    ]),
    "",
    new Set(["me@example.com"]),
  );
  assert.equal(local(e.start), "2026-12-02 15:00");
  assert.equal(local(e.end), "2026-12-02 15:45");
  assert.equal(e.timeZone, "");
  assert.equal(e.location, "Example Golf Resort, Main Street 1");
  assert.equal(e.virtualLocation, "https://meet.google.com/abc-defg-hij");
  assert.deepEqual(e.people, ["Anna Berg"]);

  // UTC, a folded line, a length instead of an end.
  e = findEventInIcs(ics(["SUMMARY:Quick", "  call", "DTSTART:20261210T140000Z", "DURATION:PT30M"]));
  assert.equal(e.title, "Quick call");
  assert.equal(local(e.start), "2026-12-10 15:00");
  assert.equal(local(e.end), "2026-12-10 15:30");
  assert.equal(e.sourceTime, "");

  // Outlook's Windows zone names; another zone keeps the note.
  e = findEventInIcs(ics(["SUMMARY:Sync", 'DTSTART;TZID="Eastern Standard Time":20261210T090000', "DTEND;TZID=\"Eastern Standard Time\":20261210T100000"]));
  assert.equal(local(e.start), "2026-12-10 15:00");
  assert.equal(e.timeZone, "America/New_York");

  e = findEventInIcs(ics(["SUMMARY:Vánoce", "DTSTART;VALUE=DATE:20261224", "DTEND;VALUE=DATE:20261227"]));
  assert.ok(e.allDay);
  assert.equal(local(e.end), "2026-12-27 00:00");

  assert.equal(findEventInIcs(ics(["SUMMARY:Gone", "STATUS:CANCELLED", "DTSTART:20261210T140000Z"])), null);
  assert.equal(findEventInIcs("not a calendar"), null);
});

test("Chinese: CST is China time, bare 「N点」 counts only next to a date", () => {
  process.env.TZ = "Europe/Prague";
  let e = find("电话会议", "12月10日 下午3点 CST 开会。");
  assert.ok(e);
  assert.equal(e.timeZone, "Asia/Shanghai");
  assert.equal(local(e.start), "2026-12-10 08:00");

  assert.equal(find("项目周会纪要", "12月10日会议提出了以下3点意见，请大家查看。")?.start.getHours() ?? null, null);
  e = find("会议", "明天开会，请准备好2点材料。");
  assert.ok(!e || e.allDay);

  e = find("会议", "明天3点开会");
  assert.equal(local(e.start), "2026-12-08 15:00");
  e = find("面试", "下周三3点钟见");
  assert.equal(local(e.start), "2026-12-16 15:00");
});

test("English: version numbers and decimals are not times", () => {
  const e = find("Release meeting", "We will meet on Wednesday to discuss version 2.10 and 3.5 hours of work.");
  assert.ok(!e || e.allDay || e.start.getHours() !== 2);
  assert.equal(local(find("Call", "Call on Wednesday at 9.30 please.").start), "2026-12-09 09:30");
});
