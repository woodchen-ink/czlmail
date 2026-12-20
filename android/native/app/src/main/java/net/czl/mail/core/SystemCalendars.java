package net.czl.mail.core;

import android.accounts.Account;
import android.content.ContentProviderOperation;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.graphics.Color;
import android.net.Uri;
import android.provider.CalendarContract;
import android.provider.CalendarContract.Calendars;
import android.provider.CalendarContract.Events;
import android.util.Log;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Map;
import java.util.Set;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * 系统日历里本程序账号下的日历与事件 (只读日历)。行的含义与换算见内核的 system_sync_events.rs,
 * 这里只把字段写到 CalendarContract 的列上:
 *
 * - 日历的 _SYNC_ID 是内核给的 key; 事件的 _SYNC_ID 是 key, SYNC_DATA1 存哈希。
 * - 重复事件里改过或删掉的一次是「例外行」: 没有 _SYNC_ID, 用 ORIGINAL_SYNC_ID 指向所属事件。
 * - 内容变了的事件删掉重建 (连同例外行), 不逐列更新。
 * - 不写提醒: 本程序自己弹通知, 写了系统日历会再弹一遍。
 */
final class SystemCalendars {
    private static final String TAG = "CzlSystemSync";
    /** 服务器没给颜色或认不出时用的颜色 (与界面新建日历的默认色相同)。 */
    private static final int DEFAULT_COLOR = 0xFF5B7FA6;
    private static final String OWNED = Events.ACCOUNT_NAME + "=? AND " + Events.ACCOUNT_TYPE + "=?";

    private SystemCalendars() {}

    static JSONObject sync(Context ctx, Account account, JSONObject payload) throws Exception {
        ContentResolver cr = ctx.getContentResolver();
        Map<String, Long> calendarIds = syncCalendars(cr, account, payload.optJSONArray("calendars"));
        int[] counts = syncEvents(cr, account, calendarIds, payload.optJSONArray("events"));
        return new JSONObject().put("written", counts[0]).put("removed", counts[1]).put("skipped", counts[2]);
    }

    /** 清掉本账号下的全部日历 (事件随日历一起删)。 */
    static void clear(Context ctx, Account account) {
        ctx.getContentResolver().delete(SystemSync.asSyncAdapter(Calendars.CONTENT_URI, account), OWNED, owner(account));
    }

    private static String[] owner(Account account) {
        return new String[] {account.name, account.type};
    }

    // ---- 日历

    /** 让系统里的日历与 wanted 一致, 返回 key → 系统里的日历 id。 */
    private static Map<String, Long> syncCalendars(ContentResolver cr, Account account, JSONArray wanted) {
        Uri uri = SystemSync.asSyncAdapter(Calendars.CONTENT_URI, account);
        Map<String, Long> ids = new HashMap<>();
        Map<String, String> shown = new HashMap<>();
        try (Cursor c = cr.query(uri,
                new String[] {Calendars._ID, Calendars._SYNC_ID, Calendars.CALENDAR_DISPLAY_NAME, Calendars.CALENDAR_COLOR},
                OWNED, owner(account), null)) {
            while (c != null && c.moveToNext()) {
                String key = c.getString(1);
                if (key == null || ids.containsKey(key)) {
                    // 不是这里建的或重复的行: 删掉。
                    cr.delete(uri, Calendars._ID + "=?", new String[] {String.valueOf(c.getLong(0))});
                    continue;
                }
                ids.put(key, c.getLong(0));
                shown.put(key, c.getString(2) + "\n" + c.getInt(3));
            }
        }
        Set<String> keep = new HashSet<>();
        for (int i = 0; wanted != null && i < wanted.length(); i++) {
            JSONObject w = wanted.optJSONObject(i);
            if (w == null) continue;
            String key = w.optString("key");
            if (key.isEmpty() || !keep.add(key)) continue;
            String name = w.optString("name");
            int color = color(w.optString("color"));
            ContentValues v = new ContentValues();
            v.put(Calendars.CALENDAR_DISPLAY_NAME, name);
            v.put(Calendars.CALENDAR_COLOR, color);
            Long id = ids.get(key);
            if (id == null) {
                v.put(Calendars.ACCOUNT_NAME, account.name);
                v.put(Calendars.ACCOUNT_TYPE, account.type);
                v.put(Calendars._SYNC_ID, key);
                v.put(Calendars.NAME, key);
                v.put(Calendars.OWNER_ACCOUNT, account.name);
                v.put(Calendars.CALENDAR_ACCESS_LEVEL, Calendars.CAL_ACCESS_READ);
                v.put(Calendars.SYNC_EVENTS, 1);
                v.put(Calendars.VISIBLE, 1);
                Uri created = cr.insert(uri, v);
                if (created != null) ids.put(key, Long.parseLong(created.getLastPathSegment()));
            } else if (!(name + "\n" + color).equals(shown.get(key))) {
                cr.update(uri, v, Calendars._ID + "=?", new String[] {String.valueOf(id)});
            }
        }
        for (Map.Entry<String, Long> e : new HashMap<>(ids).entrySet()) {
            if (keep.contains(e.getKey())) continue;
            cr.delete(uri, Calendars._ID + "=?", new String[] {String.valueOf(e.getValue())});
            ids.remove(e.getKey());
        }
        return ids;
    }

    /** "#rrggbb" 等 CSS 写法 → ARGB; 认不出时用默认色。 */
    private static int color(String css) {
        try {
            return css.isEmpty() ? DEFAULT_COLOR : (Color.parseColor(css) | 0xFF000000);
        } catch (IllegalArgumentException e) {
            return DEFAULT_COLOR;
        }
    }

    // ---- 事件

    /** 让系统里的事件与 wanted 一致。返回 {写入, 删除, 写不进去而跳过} 的条数。 */
    private static int[] syncEvents(ContentResolver cr, Account account, Map<String, Long> calendarIds, JSONArray wanted) {
        Uri uri = SystemSync.asSyncAdapter(Events.CONTENT_URI, account);
        // 系统里已有的事件 (不含例外行): key → "哈希\n日历 id"。
        Map<String, String> have = new HashMap<>();
        try (Cursor c = cr.query(uri, new String[] {Events._SYNC_ID, Events.SYNC_DATA1, Events.CALENDAR_ID},
                OWNED + " AND " + Events._SYNC_ID + " IS NOT NULL", owner(account), null)) {
            while (c != null && c.moveToNext()) have.put(c.getString(0), c.getString(1) + "\n" + c.getLong(2));
        }
        int written = 0, removed = 0, skipped = 0;
        Set<String> keep = new HashSet<>();
        for (int i = 0; wanted != null && i < wanted.length(); i++) {
            JSONObject w = wanted.optJSONObject(i);
            if (w == null) continue;
            String key = w.optString("key");
            Long calendarId = calendarIds.get(w.optString("calendar"));
            if (key.isEmpty() || calendarId == null || !keep.add(key)) continue;
            String state = have.get(key);
            if ((w.optString("hash") + "\n" + calendarId).equals(state)) continue;
            if (state != null) delete(cr, uri, account, key);
            try {
                cr.applyBatch(CalendarContract.AUTHORITY, inserts(uri, calendarId, key, w));
                written++;
            } catch (Exception e) {
                // 系统日历不接受的事件 (它读不懂的重复规则等) 跳过, 不拖累别的; 只记异常类型, 不记事件内容。
                Log.w(TAG, "event not written: " + e.getClass().getSimpleName());
                delete(cr, uri, account, key);
                skipped++;
            }
        }
        for (String key : have.keySet()) {
            if (keep.contains(key)) continue;
            delete(cr, uri, account, key);
            removed++;
        }
        return new int[] {written, removed, skipped};
    }

    /** 删掉一个事件和它的例外行。 */
    private static void delete(ContentResolver cr, Uri uri, Account account, String key) {
        String[] args = {account.name, account.type, key};
        cr.delete(uri, OWNED + " AND " + Events.ORIGINAL_SYNC_ID + "=?", args);
        cr.delete(uri, OWNED + " AND " + Events._SYNC_ID + "=?", args);
    }

    private static ArrayList<ContentProviderOperation> inserts(Uri uri, long calendarId, String key, JSONObject w) {
        boolean allDay = w.optBoolean("allDay");
        String zone = w.optString("timeZone", "UTC");
        ArrayList<ContentProviderOperation> ops = new ArrayList<>();

        ContentValues v = new ContentValues();
        v.put(Events.CALENDAR_ID, calendarId);
        v.put(Events._SYNC_ID, key);
        v.put(Events.SYNC_DATA1, w.optString("hash"));
        v.put(Events.TITLE, w.optString("title"));
        v.put(Events.DESCRIPTION, w.optString("description"));
        v.put(Events.EVENT_LOCATION, w.optString("location"));
        v.put(Events.DTSTART, w.optLong("start"));
        v.put(Events.EVENT_TIMEZONE, zone);
        v.put(Events.ALL_DAY, allDay ? 1 : 0);
        v.put(Events.STATUS, status(w.optString("status")));
        String rrule = w.optString("rrule");
        if (rrule.isEmpty()) {
            v.put(Events.DTEND, w.optLong("end"));
        } else {
            // 重复事件只认 DURATION, 给了 DTEND 系统日历会拒绝。
            v.put(Events.RRULE, rrule);
            v.put(Events.DURATION, w.optString("duration"));
        }
        ops.add(ContentProviderOperation.newInsert(uri).withValues(v).build());

        JSONArray exceptions = w.optJSONArray("exceptions");
        for (int i = 0; exceptions != null && i < exceptions.length(); i++) {
            JSONObject x = exceptions.optJSONObject(i);
            if (x == null) continue;
            ContentValues e = new ContentValues();
            e.put(Events.CALENDAR_ID, calendarId);
            e.put(Events.ORIGINAL_SYNC_ID, key);
            e.put(Events.ORIGINAL_INSTANCE_TIME, x.optLong("original"));
            e.put(Events.ORIGINAL_ALL_DAY, allDay ? 1 : 0);
            e.put(Events.TITLE, x.optString("title"));
            e.put(Events.DESCRIPTION, w.optString("description"));
            e.put(Events.EVENT_LOCATION, w.optString("location"));
            e.put(Events.DTSTART, x.optLong("start"));
            e.put(Events.DTEND, x.optLong("end"));
            e.put(Events.EVENT_TIMEZONE, zone);
            e.put(Events.ALL_DAY, allDay ? 1 : 0);
            e.put(Events.STATUS, x.optBoolean("cancelled") ? Events.STATUS_CANCELED : status(w.optString("status")));
            ops.add(ContentProviderOperation.newInsert(uri).withValues(e).withValueBackReference(Events.ORIGINAL_ID, 0).build());
        }
        return ops;
    }

    private static int status(String s) {
        switch (s) {
            case "tentative":
                return Events.STATUS_TENTATIVE;
            case "cancelled":
                return Events.STATUS_CANCELED;
            default:
                return Events.STATUS_CONFIRMED;
        }
    }
}
