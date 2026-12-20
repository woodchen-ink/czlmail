package net.czl.mail.core;

import android.accounts.AbstractAccountAuthenticator;
import android.accounts.Account;
import android.accounts.AccountAuthenticatorResponse;
import android.accounts.AccountManager;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.IBinder;
import net.czl.mail.MainActivity;

/**
 * 向系统登记本程序的账号类型 (SystemSync.ACCOUNT_TYPE): 系统日历 / 通讯录里的数据必须挂在一个登记过的账号下,
 * 否则会被系统当成无主数据清掉。账号里不存任何凭据, 登录仍在程序里完成; 账号由 SystemSync 在开启同步时建立。
 */
public final class SystemAccountService extends Service {
    private Authenticator authenticator;

    @Override
    public void onCreate() {
        authenticator = new Authenticator(this);
    }

    @Override
    public IBinder onBind(Intent intent) {
        return authenticator.getIBinder();
    }

    private static final class Authenticator extends AbstractAccountAuthenticator {
        private final Context ctx;

        Authenticator(Context ctx) {
            super(ctx);
            this.ctx = ctx;
        }

        /** 用户在系统设置里点「添加账号 → CZL Mail」: 账号不在这里建, 打开程序 (同步开关在程序的设置里)。 */
        @Override
        public Bundle addAccount(AccountAuthenticatorResponse response, String accountType, String authTokenType,
                String[] requiredFeatures, Bundle options) {
            Bundle b = new Bundle();
            b.putParcelable(AccountManager.KEY_INTENT, new Intent(ctx, MainActivity.class));
            return b;
        }

        @Override
        public Bundle editProperties(AccountAuthenticatorResponse response, String accountType) {
            return null;
        }

        @Override
        public Bundle confirmCredentials(AccountAuthenticatorResponse response, Account account, Bundle options) {
            return null;
        }

        @Override
        public Bundle getAuthToken(AccountAuthenticatorResponse response, Account account, String authTokenType, Bundle options) {
            return null;
        }

        @Override
        public String getAuthTokenLabel(String authTokenType) {
            return null;
        }

        @Override
        public Bundle updateCredentials(AccountAuthenticatorResponse response, Account account, String authTokenType, Bundle options) {
            return null;
        }

        @Override
        public Bundle hasFeatures(AccountAuthenticatorResponse response, Account account, String[] features) {
            Bundle b = new Bundle();
            b.putBoolean(AccountManager.KEY_BOOLEAN_RESULT, false);
            return b;
        }
    }
}
