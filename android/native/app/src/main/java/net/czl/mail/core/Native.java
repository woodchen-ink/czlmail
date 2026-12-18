package net.czl.mail.core;

import android.content.Context;

/**
 * 内核的 JNI 入口, 实现在 desktop/rust-mobile/src/jni_glue.rs (libczlcore.so)。
 * 字符串一律以 UTF-8 字节数组传递 (JNI 的 modified UTF-8 处理不了 emoji)。
 */
final class Native {
    private Native() {}

    /** 在 start 之前设置内核看到的环境变量。 */
    static native void setenv(byte[] key, byte[] value);

    /** 启动内核。context 为应用的 Context: 内核的 TLS 证书校验要经它调系统的信任管理器。 */
    static native void start(Context context);

    /** 返回值首字节 '0' 表示成功 (其后是结果 JSON), '1' 表示失败 (其后是错误文本)。 */
    static native byte[] call(byte[] method, byte[] args);

    static native LocalResponse serve(byte[] method, byte[] url, byte[] headers);

    static native void hostReply(long id, byte[] reply);

    static native void openURL(byte[] url);

    static native void notificationActivated(byte[] actionId);

    /** 程序回到前台。 */
    static native void resume();

    // 以下由内核线程回调, 线程不固定。

    static void onEvent(byte[] name, byte[] args) {
        Core.emit(Core.text(name), Core.text(args));
    }

    static void onHost(long id, byte[] kind, byte[] payload) {
        HostHandler.handle(id, Core.text(kind), Core.text(payload));
    }
}
