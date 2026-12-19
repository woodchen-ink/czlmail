package net.czl.mail.core;

import android.Manifest;
import android.accounts.Account;
import android.accounts.AccountManager;
import android.content.Context;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.provider.CalendarContract;
import android.util.Log;
import androidx.core.content.ContextCompat;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.json.JSONObject;
import net.czl.mail.MainActivity;
import net.czl.mail.R;

/**
 * 把内核交来的日程 / 联系人写进系统日历 / 系统通讯录 (内核的 syncSystemCalendars / syncSystemContacts 请求,
 * 载荷见 desktop/rust-core/src/app/system_sync.rs)。单向、只读: 系统应用里看得到, 不能在那边改。
 *
 * 数据挂在本程序自己的系统账号下 (账号类型 ACCOUNT_TYPE, 由 SystemAccountService 登记), 与用户别的账号分开;
 * 两个开关都关掉时把账号删掉, 系统随之清掉账号下的全部数据。卸载程序时系统也会这样清。
 *
 * 内核每次交来的是应有的全部行, 这里按每行的哈希与系统里已有的比对, 只增删改有变化的 (SystemCalendars / SystemContacts)。
 * 都在一条后台线程上顺序执行: 首次写入几千行要好几秒, 不能占着内核的回调线程。
 */
public final class SystemSync {
    private static final String TAG = "CzlSystemSync";
    /** 与 res/xml/authenticator.xml、sync_calendars.xml、sync_contacts.xml 里的 accountType 一致。 */
    static final String ACCOUNT_TYPE = "net.czl.mail";
    private static final String PREFS = "czl_system_sync";
    static final String KIND_CALENDARS = "calendars";
    static final String KIND_CONTACTS = "contacts";

    private static final String[] CALENDAR_PERMISSIONS = {Manifest.permission.READ_CALENDAR, Manifest.permission.WRITE_CALENDAR};
    private static final String[] CONTACTS_PERMISSIONS = {Manifest.permission.READ_CONTACTS, Manifest.permission.WRITE_CONTACTS};

    private static final ExecutorService worker = Executors.newSingleThreadExecutor(r -> new Thread(r, "czl-system-sync"));
    /** 正在等用户答复的权限请求 (同一时间只有一个系统权限对话框)。 */
    private static long pendingRequest = -1;
    private static String pendingKind;

    private SystemSync() {}

    // ---- 权限

    private static String[] permissions(String kind) {
        return KIND_CONTACTS.equals(kind) ? CONTACTS_PERMISSIONS : CALENDAR_PERMISSIONS;
    }

    private static boolean granted(Context ctx, String kind) {
        for (String p : permissions(kind)) {
            if (ContextCompat.checkSelfPermission(ctx, p) != PackageManager.PERMISSION_GRANTED) return false;
        }
        return true;
    }

    private static String denied(String kind) {
        return KIND_CONTACTS.equals(kind) ? "2276 contacts permission denied" : "2274 calendar permission denied";
    }

    /** 内核的 systemSyncPermission 请求 (主线程): 已经有权限就直接答复, 否则弹系统的权限对话框。 */
    static void requestPermission(Context ctx, MainActivity activity, long id, String kind) {
        if (granted(ctx, kind)) {
            Core.reply(id, null, null);
            return;
        }
        if (activity == null || pendingRequest >= 0) {
            Core.reply(id, null, denied(kind));
            return;
        }
        pendingRequest = id;
        pendingKind = kind;
        activity.requestSystemPermissions(permissions(kind));
    }

    /** 权限对话框关闭 (主线程)。用户选了「不再询问」时系统不弹框直接到这里, 同样按没授权答复。 */
    public static void onPermissionResult(Context ctx) {
        long id = pendingRequest;
        String kind = pendingKind;
        pendingRequest = -1;
        pendingKind = null;
        if (id < 0) return;
        Core.reply(id, null, granted(ctx, kind) ? null : denied(kind));
    }

    // ---- 同步

    /** 内核的 syncSystemCalendars / syncSystemContacts 请求。失败要如实答复: 权限没了时内核据此关掉开关。 */
    static void sync(Context ctx, long id, String kind, JSONObject payload) {
        worker.execute(() -> {
            try {
                Core.reply(id, run(ctx, kind, payload), null);
            } catch (Exception e) {
                // 只有权限确实没了才按「没授权」答复 (内核据此关掉开关); 别的 SecurityException 是这里的错, 不能让开关跟着关。
                if (e instanceof SecurityException && !granted(ctx, kind)) {
                    Core.reply(id, null, denied(kind));
                    return;
                }
                // 只记异常本身, 不记载荷: 里面是用户的日程与联系人。
                Log.e(TAG, "sync " + kind, e);
                String code = KIND_CONTACTS.equals(kind) ? "2279 system contacts sync failed: " : "2278 system calendar sync failed: ";
                Core.reply(id, null, code + e.getClass().getSimpleName());
            }
        });
    }

    private static JSONObject run(Context ctx, String kind, JSONObject payload) throws Exception {
        boolean enabled = payload.optBoolean("enabled");
        SharedPreferences prefs = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        prefs.edit().putBoolean(kind, enabled).apply();
        boolean contacts = KIND_CONTACTS.equals(kind);

        if (!enabled) {
            Account account = existingAccount(ctx);
            if (account == null) return null;
            boolean otherOn = prefs.getBoolean(contacts ? KIND_CALENDARS : KIND_CONTACTS, false);
            if (!otherOn) {
                // 两种都不同步了: 删掉账号, 系统把它名下的日历与联系人一并清掉 (不需要权限)。
                AccountManager.get(ctx).removeAccountExplicitly(account);
            } else if (granted(ctx, kind)) {
                if (contacts) SystemContacts.clear(ctx, account);
                else SystemCalendars.clear(ctx, account);
            }
            // 另一种还开着、这一种的权限又被收回时删不了这一种的数据, 留到账号被删时由系统清。
            return null;
        }
        if (!granted(ctx, kind)) throw new SecurityException(kind);
        Account account = ensureAccount(ctx);
        return contacts ? SystemContacts.sync(ctx, account, payload) : SystemCalendars.sync(ctx, account, payload);
    }

    // ---- 账号

    private static Account existingAccount(Context ctx) {
        Account[] list = AccountManager.get(ctx).getAccountsByType(ACCOUNT_TYPE);
        return list.length > 0 ? list[0] : null;
    }

    /** 本程序的系统账号, 没有就建一个 (名字即程序名)。用户在系统设置里删掉它后, 下一轮同步会重新建。 */
    private static Account ensureAccount(Context ctx) {
        Account account = existingAccount(ctx);
        if (account != null) return account;
        account = new Account(ctx.getString(R.string.app_name), ACCOUNT_TYPE);
        if (!AccountManager.get(ctx).addAccountExplicitly(account, null, null)) {
            throw new IllegalStateException("add account");
        }
        // 不调 ContentResolver.setIsSyncable / setSyncAutomatically: 它们要 WRITE_SYNC_SETTINGS 权限,
        // 而同步适配器的声明里已经写了 isAlwaysSyncable (SystemSyncService 什么也不做, 系统偶尔调一次无妨)。
        return account;
    }

    /** 以同步适配器的身份访问: 能写只读日历与同步列, 删除是真删而不是打删除标记。 */
    static Uri asSyncAdapter(Uri uri, Account account) {
        return uri.buildUpon()
            .appendQueryParameter(CalendarContract.CALLER_IS_SYNCADAPTER, "true")
            .appendQueryParameter(CalendarContract.Calendars.ACCOUNT_NAME, account.name)
            .appendQueryParameter(CalendarContract.Calendars.ACCOUNT_TYPE, account.type)
            .build();
    }
}
