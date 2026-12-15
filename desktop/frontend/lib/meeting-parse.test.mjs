import test from "node:test";
import assert from "node:assert/strict";

// The user of these tests lives in Prague; the parser reads times without a zone in the local one.
process.env.TZ = "Europe/Prague";

const { findEvent, findEventInIcs, withoutQuotedHtml } = await import("./meeting-parse.ts");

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

// ---- 引用的往来 -----------------------------------------------------------------------------

const replySent = new Date(2026, 11, 14, 18, 45); // Monday 14.12.2026 18:45
const reply = (subject, text) => findEvent({ subject, text, sentAt: replySent, sender: "Tom" });
// The reader turns the HTML into text with DOMParser; for the tests block tags become line breaks.
const htmlText = (html) =>
  withoutQuotedHtml(html)
    .replace(/<br\s*\/?>|<\/(?:p|div|blockquote|tr|li)>/gi, "\n")
    .replace(/<[^>]+>/g, "")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
const ownReply =
  "Hi,\n\nThe shipping cost is 25 USD per box, delivery takes 5 to 7 working days. Customs duty is paid by the receiver.\n\nBest regards\nTom\nSales department";

test("A reply's quoted attribution line is not a meeting (seen: 「周一 18:35」 became next Monday)", () => {
  // As DOMParser turns the HTML into text: the attribution line and the quote have no 「>」.
  const text = `${ownReply}\n\n在 2026/12/14周一 18:35，someone@example.com 写道：\n\nCould you tell me the shipping cost to Prague?\n`;
  assert.equal(reply("Re: Shipping cost to Prague", text), null);
  const html =
    `<div>Hi,</div><div><br></div><div>The shipping cost is 25 USD per box, delivery takes 5 to 7 working days.</div><div>Tom</div>` +
    `<div class="czl-quote"><div>在 2026/12/14周一 18:35，someone@example.com 写道：</div><blockquote>Could you tell me the shipping cost?</blockquote></div>`;
  assert.equal(htmlText(html).includes("18:35"), false);
  assert.equal(reply("Re: Shipping cost to Prague", htmlText(html)), null);
});

test("Attribution lines in every language end what the sender wrote", () => {
  for (const line of [
    "在 2026/12/14周一 18:35，someone@example.com 写道：",
    "someone <someone@example.com> 于2026年12月14日周一 18:35写道：",
    "On Mon, Dec 14, 2026 at 6:35 PM Someone <someone@example.com> wrote:",
    "On Mon, Dec 14, 2026 at 6:35 PM Someone <\nsomeone@example.com> wrote:",
    "Am Mo., 14. Dez. 2026 um 18:35 Uhr schrieb Someone <someone@example.com>:",
    "Dne 14. 12. 2026 v 18:35 Someone napsal(a):",
    "14.12.2026, 18:35, Someone пишет:",
  ]) {
    // The quoted message proposes a meeting; it is old news in the reply.
    const text = `${ownReply}\n\n${line}\n\nCan we have a call tomorrow at 10:00? Meeting on 16.12. v 15:00, Besprechung am Mittwoch um 15 Uhr.\n`;
    assert.equal(reply("Re: Shipping", text), null, line);
  }
});

test("Outlook headers, forward headers and 「>」 lines start the quote", () => {
  for (const quote of [
    "From: Someone <someone@example.com>\nSent: Monday, December 14, 2026 6:35 PM\nTo: Tom\nSubject: Shipping\n\nLet's have a call on December 16 at 10:00.",
    "发件人: someone@example.com\n发送时间: 2026年12月14日 18:35\n收件人: Tom\n主题: 运费\n\n12月16日下午3点开会讨论。",
    "---------- Forwarded message ---------\nFrom: Someone <someone@example.com>\nDate: Mon, Dec 14, 2026 at 6:35 PM\n\nMeeting on December 16 at 10:00.",
    "------------------ 原始邮件 ------------------\n12月16日下午3点开会讨论。",
    "> Let's have a call on December 16 at 10:00.\n> Someone",
  ]) {
    assert.equal(reply("Re: Shipping", `${ownReply}\n\n${quote}`), null, quote);
  }
  // A forward with nothing written above it: only the subject can suggest something.
  assert.equal(reply("Fwd: Shipping", "---------- Forwarded message ---------\nMeeting on December 16 at 10:00."), null);
  // 「From: 9:00 / To: 10:00」 in what the sender wrote is not a header block.
  const e = reply("Workshop", "Workshop on December 16\nFrom: 9:00\nTo: 10:00\nRoom 4");
  assert.equal(local(e.start), "2026-12-16 09:00");
});

test("Quote containers of other mail programs are dropped from the HTML", () => {
  const quoted = "Let's have a call on December 16 at 10:00.";
  for (const html of [
    // Gmail
    `<div dir="ltr">${ownReply}</div><br><div class="gmail_quote"><div dir="ltr" class="gmail_attr">On Mon, Dec 14, 2026 at 6:35 PM Someone &lt;someone@example.com&gt; wrote:<br></div><blockquote class="gmail_quote" style="margin:0 0 0 .8ex"><div>${quoted}</div></blockquote></div>`,
    // Outlook: everything after the reply header is the old message
    `<div>${ownReply}</div><div id="appendonsend"></div><hr style="display:inline-block;width:98%"><div id="divRplyFwdMsg" dir="ltr"><b>From:</b> Someone<br><b>Sent:</b> Monday<br></div><div>${quoted}</div>`,
    `<div>${ownReply}</div><hr><div id="divRplyFwdMsg"><b>From:</b> Someone</div><div>${quoted}</div>`,
    // Apple Mail: the attribution line sits outside the blockquote
    `<div>${ownReply}</div><div><br><blockquote type="cite"><div>On 14. 12. 2026, at 18:35, Someone wrote:</div><div>${quoted}</div><blockquote type="cite">older</blockquote></blockquote></div>`,
    // Thunderbird
    `<p>${ownReply}</p><div class="moz-cite-prefix">On 14.12.26 18:35, Someone wrote:<br></div><blockquote type="cite" cite="mid:x@example.com">${quoted}</blockquote>`,
  ]) {
    const text = htmlText(html);
    assert.equal(text.includes("December 16"), false, html);
    assert.ok(text.includes("Customs duty"), html);
    assert.equal(reply("Re: Shipping", text), null, html);
  }
  // Nested quotes are counted, so what follows the outer one is kept (an inline reply).
  const inline = htmlText(
    `<blockquote>Can you come? <blockquote>Older: call on December 15 at 9:00</blockquote> Thanks</blockquote><div>Yes, the meeting on December 17 at 14:00 works for me.</div>`,
  );
  assert.equal(inline, "Yes, the meeting on December 17 at 14:00 works for me.");
});

test("What the reply itself says about a meeting still counts, not the time in the quote", () => {
  const text =
    "Hi,\n\nThanks. Let's have a call on Wednesday at 10:00 to go through the rates.\n\nTom\n\n" +
    "在 2026/12/14周一 18:35，someone@example.com 写道：\n\nCan we meet on December 18 at 16:00?\n";
  const e = reply("Re: Shipping", text);
  assert.ok(e);
  assert.equal(local(e.start), "2026-12-16 10:00");
});

test("A weekday or 「tomorrow」 with a time is no meeting without a meeting word", () => {
  assert.equal(reply("Shipping", "The truck leaves tomorrow at 10:00 from the warehouse."), null);
  assert.equal(reply("运费", "周一 18:35 已经发出。"), null);
  // A weekday right after a date only names that day, it is not the next such weekday.
  const e = reply("会议", "2026/12/17周四 15:00 开会");
  assert.equal(local(e.start), "2026-12-17 15:00");
  assert.equal(local(reply("会议", "12月21日（周一）下午3点开会").start), "2026-12-21 15:00");
});
