package net.czl.mail.core;

import android.accounts.Account;
import android.content.ContentProviderOperation;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.provider.ContactsContract;
import android.provider.ContactsContract.CommonDataKinds.Email;
import android.provider.ContactsContract.CommonDataKinds.Event;
import android.provider.ContactsContract.CommonDataKinds.Nickname;
import android.provider.ContactsContract.CommonDataKinds.Note;
import android.provider.ContactsContract.CommonDataKinds.Organization;
import android.provider.ContactsContract.CommonDataKinds.Phone;
import android.provider.ContactsContract.CommonDataKinds.StructuredName;
import android.provider.ContactsContract.CommonDataKinds.StructuredPostal;
import android.provider.ContactsContract.CommonDataKinds.Website;
import android.provider.ContactsContract.Data;
import android.provider.ContactsContract.RawContacts;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Map;
import java.util.Set;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * 系统通讯录里本程序账号下的联系人 (只读)。字段的含义与取法见内核的 system_sync_contacts.rs,
 * 这里只把它们写成 ContactsContract 的数据行:
 *
 * - 每个联系人一条 RawContacts: SOURCE_ID 是内核给的 key, SYNC1 存哈希, RAW_CONTACT_IS_READ_ONLY 置 1。
 * - 内容变了的联系人保留 RawContacts 行 (系统那边与别的联系人的合并、收藏不受影响), 数据行全部换掉。
 * - 每个联系人一次 applyBatch: 要么整个写进去, 要么不写。
 */
final class SystemContacts {
    private static final String OWNED = RawContacts.ACCOUNT_NAME + "=? AND " + RawContacts.ACCOUNT_TYPE + "=?";

    private SystemContacts() {}

    static JSONObject sync(Context ctx, Account account, JSONObject payload) throws Exception {
        ContentResolver cr = ctx.getContentResolver();
        Uri raw = SystemSync.asSyncAdapter(RawContacts.CONTENT_URI, account);
        Uri data = SystemSync.asSyncAdapter(Data.CONTENT_URI, account);

        Map<String, Long> ids = new HashMap<>();
        Map<String, String> hashes = new HashMap<>();
        try (Cursor c = cr.query(raw, new String[] {RawContacts._ID, RawContacts.SOURCE_ID, RawContacts.SYNC1, RawContacts.DELETED},
                OWNED, new String[] {account.name, account.type}, null)) {
            while (c != null && c.moveToNext()) {
                long id = c.getLong(0);
                String key = c.getString(1);
                // 不是这里建的、重复的、或被打了删除标记的行: 真删掉, 该有的下面重建。
                if (key == null || c.getInt(3) != 0 || ids.containsKey(key)) {
                    cr.delete(raw, RawContacts._ID + "=?", new String[] {String.valueOf(id)});
                    continue;
                }
                ids.put(key, id);
                hashes.put(key, c.getString(2));
            }
        }

        int written = 0, removed = 0;
        Set<String> keep = new HashSet<>();
        JSONArray wanted = payload.optJSONArray("contacts");
        for (int i = 0; wanted != null && i < wanted.length(); i++) {
            JSONObject w = wanted.optJSONObject(i);
            if (w == null) continue;
            String key = w.optString("key");
            if (key.isEmpty() || !keep.add(key)) continue;
            String hash = w.optString("hash");
            if (hash.equals(hashes.get(key))) continue;

            ArrayList<ContentProviderOperation> ops = new ArrayList<>();
            Long id = ids.get(key);
            if (id == null) {
                ops.add(ContentProviderOperation.newInsert(raw)
                    .withValue(RawContacts.ACCOUNT_NAME, account.name)
                    .withValue(RawContacts.ACCOUNT_TYPE, account.type)
                    .withValue(RawContacts.SOURCE_ID, key)
                    .withValue(RawContacts.SYNC1, hash)
                    .withValue(RawContacts.RAW_CONTACT_IS_READ_ONLY, 1)
                    .build());
            } else {
                ops.add(ContentProviderOperation.newDelete(data)
                    .withSelection(Data.RAW_CONTACT_ID + "=?", new String[] {String.valueOf(id)})
                    .build());
                ops.add(ContentProviderOperation.newUpdate(raw)
                    .withSelection(RawContacts._ID + "=?", new String[] {String.valueOf(id)})
                    .withValue(RawContacts.SYNC1, hash)
                    .build());
            }
            for (ContentValues row : rows(w)) {
                ContentProviderOperation.Builder b = ContentProviderOperation.newInsert(data).withValues(row);
                if (id == null) b.withValueBackReference(Data.RAW_CONTACT_ID, 0);
                else b.withValue(Data.RAW_CONTACT_ID, id);
                ops.add(b.build());
            }
            cr.applyBatch(ContactsContract.AUTHORITY, ops);
            written++;
        }
        for (Map.Entry<String, Long> e : ids.entrySet()) {
            if (keep.contains(e.getKey())) continue;
            cr.delete(raw, RawContacts._ID + "=?", new String[] {String.valueOf(e.getValue())});
            removed++;
        }
        return new JSONObject().put("written", written).put("removed", removed);
    }

    /** 清掉本账号下的全部联系人。 */
    static void clear(Context ctx, Account account) {
        ctx.getContentResolver().delete(SystemSync.asSyncAdapter(RawContacts.CONTENT_URI, account), OWNED,
            new String[] {account.name, account.type});
    }

    // ---- 数据行

    private static ArrayList<ContentValues> rows(JSONObject w) {
        ArrayList<ContentValues> out = new ArrayList<>();

        ContentValues name = row(StructuredName.CONTENT_ITEM_TYPE);
        put(name, StructuredName.DISPLAY_NAME, w.optString("displayName"));
        put(name, StructuredName.PREFIX, w.optString("prefix"));
        put(name, StructuredName.GIVEN_NAME, w.optString("given"));
        put(name, StructuredName.MIDDLE_NAME, w.optString("middle"));
        put(name, StructuredName.FAMILY_NAME, w.optString("surname"));
        put(name, StructuredName.SUFFIX, w.optString("suffix"));
        if (name.size() > 1) out.add(name);

        ContentValues nick = row(Nickname.CONTENT_ITEM_TYPE);
        put(nick, Nickname.NAME, w.optString("nickname"));
        if (nick.size() > 1) out.add(nick);

        ContentValues org = row(Organization.CONTENT_ITEM_TYPE);
        put(org, Organization.COMPANY, w.optString("organization"));
        put(org, Organization.DEPARTMENT, w.optString("department"));
        put(org, Organization.TITLE, w.optString("jobTitle"));
        if (org.size() > 1) {
            org.put(Organization.TYPE, Organization.TYPE_WORK);
            out.add(org);
        }

        JSONArray emails = w.optJSONArray("emails");
        for (int i = 0; emails != null && i < emails.length(); i++) {
            JSONObject e = emails.optJSONObject(i);
            if (e == null || e.optString("value").isEmpty()) continue;
            ContentValues v = row(Email.CONTENT_ITEM_TYPE);
            v.put(Email.ADDRESS, e.optString("value"));
            type(v, Email.TYPE, Email.LABEL, e.optString("label"), Email.TYPE_CUSTOM,
                byContext(e.optString("context"), Email.TYPE_WORK, Email.TYPE_HOME, Email.TYPE_OTHER));
            out.add(v);
        }

        JSONArray phones = w.optJSONArray("phones");
        for (int i = 0; phones != null && i < phones.length(); i++) {
            JSONObject p = phones.optJSONObject(i);
            if (p == null || p.optString("value").isEmpty()) continue;
            ContentValues v = row(Phone.CONTENT_ITEM_TYPE);
            v.put(Phone.NUMBER, p.optString("value"));
            type(v, Phone.TYPE, Phone.LABEL, p.optString("label"), Phone.TYPE_CUSTOM,
                phoneType(p.optString("feature"), p.optString("context")));
            out.add(v);
        }

        JSONArray addresses = w.optJSONArray("addresses");
        for (int i = 0; addresses != null && i < addresses.length(); i++) {
            JSONObject a = addresses.optJSONObject(i);
            if (a == null) continue;
            ContentValues v = row(StructuredPostal.CONTENT_ITEM_TYPE);
            put(v, StructuredPostal.FORMATTED_ADDRESS, a.optString("full"));
            put(v, StructuredPostal.STREET, a.optString("street"));
            put(v, StructuredPostal.CITY, a.optString("city"));
            put(v, StructuredPostal.REGION, a.optString("region"));
            put(v, StructuredPostal.POSTCODE, a.optString("postcode"));
            put(v, StructuredPostal.COUNTRY, a.optString("country"));
            if (v.size() <= 1) continue;
            v.put(StructuredPostal.TYPE,
                byContext(a.optString("context"), StructuredPostal.TYPE_WORK, StructuredPostal.TYPE_HOME, StructuredPostal.TYPE_OTHER));
            out.add(v);
        }

        JSONArray sites = w.optJSONArray("websites");
        for (int i = 0; sites != null && i < sites.length(); i++) {
            String url = sites.optString(i);
            if (url.isEmpty()) continue;
            ContentValues v = row(Website.CONTENT_ITEM_TYPE);
            v.put(Website.URL, url);
            v.put(Website.TYPE, Website.TYPE_HOMEPAGE);
            out.add(v);
        }

        if (!w.optString("birthday").isEmpty()) {
            ContentValues v = row(Event.CONTENT_ITEM_TYPE);
            v.put(Event.START_DATE, w.optString("birthday"));
            v.put(Event.TYPE, Event.TYPE_BIRTHDAY);
            out.add(v);
        }

        ContentValues note = row(Note.CONTENT_ITEM_TYPE);
        put(note, Note.NOTE, w.optString("notes"));
        if (note.size() > 1) out.add(note);
        return out;
    }

    private static ContentValues row(String mimeType) {
        ContentValues v = new ContentValues();
        v.put(Data.MIMETYPE, mimeType);
        return v;
    }

    private static void put(ContentValues v, String column, String value) {
        if (value != null && !value.isEmpty()) v.put(column, value);
    }

    /** 有自定义标签时用它, 否则用按上下文推出的类型。 */
    private static void type(ContentValues v, String typeColumn, String labelColumn, String label, int custom, int fallback) {
        if (label.isEmpty()) {
            v.put(typeColumn, fallback);
        } else {
            v.put(typeColumn, custom);
            v.put(labelColumn, label);
        }
    }

    private static int byContext(String context, int work, int home, int other) {
        if ("work".equals(context)) return work;
        if ("private".equals(context)) return home;
        return other;
    }

    private static int phoneType(String feature, String context) {
        boolean work = "work".equals(context);
        switch (feature) {
            case "mobile":
                return work ? Phone.TYPE_WORK_MOBILE : Phone.TYPE_MOBILE;
            case "fax":
                return work ? Phone.TYPE_FAX_WORK : Phone.TYPE_FAX_HOME;
            case "pager":
                return work ? Phone.TYPE_WORK_PAGER : Phone.TYPE_PAGER;
            case "main-number":
                return Phone.TYPE_MAIN;
            default:
                return byContext(context, Phone.TYPE_WORK, Phone.TYPE_HOME, Phone.TYPE_OTHER);
        }
    }
}
