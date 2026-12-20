package net.czl.mail.core;

import android.accounts.Account;
import android.app.Service;
import android.content.AbstractThreadedSyncAdapter;
import android.content.ContentProviderClient;
import android.content.Context;
import android.content.Intent;
import android.content.SyncResult;
import android.os.Bundle;
import android.os.IBinder;

/**
 * 向系统声明本程序的账号类型在系统日历、系统通讯录里有数据, 且只读 (res/xml/sync_calendars.xml、sync_contacts.xml
 * 的 supportsUploading=false): 系统的日历与通讯录应用据此列出这个账号, 并且不让用户在那边编辑。
 *
 * 同步适配器本身什么也不做: 写入由内核在数据变化时驱动 (SystemSync), 不靠系统定时来调。
 * 一个服务只能声明一种数据, 所以日历与通讯录各一个子类。
 */
public abstract class SystemSyncService extends Service {
    private Adapter adapter;

    @Override
    public void onCreate() {
        adapter = new Adapter(getApplicationContext());
    }

    @Override
    public IBinder onBind(Intent intent) {
        return adapter.getSyncAdapterBinder();
    }

    public static final class Calendars extends SystemSyncService {}

    public static final class Contacts extends SystemSyncService {}

    private static final class Adapter extends AbstractThreadedSyncAdapter {
        Adapter(Context ctx) {
            super(ctx, false);
        }

        @Override
        public void onPerformSync(Account account, Bundle extras, String authority, ContentProviderClient provider, SyncResult result) {
            // 见类注释。
        }
    }
}
