package net.czl.mail.core;

import android.view.HapticFeedbackConstants;
import android.view.View;

import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;

/**
 * 页面与内核之间的插件。页面侧由 desktop/frontend/lib/native-bridge.ts 装成
 * window.go.main.App 与 window.runtime, 界面代码照常调 wailsjs 绑定 (见 desktop/frontend/wailsjs/README.md)。
 */
@CapacitorPlugin(name = "CzlCore")
public class CzlCorePlugin extends Plugin {

    @Override
    public void load() {
        Core.plugin = this;
    }

    @PluginMethod
    public void call(PluginCall call) {
        String method = call.getString("method");
        if (method == null || method.isEmpty()) {
            call.reject("2261 missing method");
            return;
        }
        String args = call.getString("args", "[]");
        Core.call(method, args, (result, error) -> {
            if (error != null) {
                call.reject(error);
                return;
            }
            JSObject ret = new JSObject();
            ret.put("result", result);
            call.resolve(ret);
        });
    }

    @PluginMethod
    public void openURL(PluginCall call) {
        if (!HostHandler.openExternal(getContext(), call.getString("url"))) {
            call.reject("2265 unsupported url");
            return;
        }
        call.resolve();
    }

    /** 手势到位时的触感 (页面侧 lib/haptics.ts)。走系统的触感反馈, 不要 VIBRATE 权限, 用户在系统里关掉触感时也不响。 */
    @PluginMethod
    public void haptic(PluginCall call) {
        int effect = "medium".equals(call.getString("kind"))
            ? HapticFeedbackConstants.LONG_PRESS
            : HapticFeedbackConstants.CLOCK_TICK;
        View view = getBridge().getWebView();
        view.post(() -> view.performHapticFeedback(effect));
        call.resolve();
    }

    /** 转发内核的事件。args 是参数数组的 JSON, 由页面侧解开。 */
    void emit(String name, String args) {
        JSObject data = new JSObject();
        data.put("name", name);
        data.put("args", args);
        notifyListeners("event", data);
    }
}
