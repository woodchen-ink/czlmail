// CZL Mail 内核 (Rust, crate czlmail-mobile) 给 iOS 原生壳的 C 接口。实现见 desktop/rust-mobile/src/ffi.rs。
//
// 函数名、参数与语义与 Go 版 (desktop/mobile_core.go 导出的 libczl.h + mobile_core.h) 相同,
// Swift 侧 Core.swift 的调用不用改; 构建脚本把模块头换成本文件即可 (见 ../IOS.md)。
//
// 返回给原生壳的字符串与字节都用 malloc 分配, 用完调 CzlFree (或 free) 释放。
// 所有函数都可以在任意线程调用; CzlCall / CzlServe 会阻塞到结果出来, 不要在主线程调。
#ifndef CZLMAIL_H
#define CZLMAIL_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// 事件推给界面: name 为事件名, args 为参数数组的 JSON (与 Wails EventsEmit 的可变参数一致)。
// 回调可能来自任意内核线程; 两个字符串只在回调期间有效。
typedef void (*CzlEventFn)(const char *name, const char *args);

// 内核向原生壳发起请求 (文件选择、打开链接、通知、角标等): kind 为请求类型, payload 为 JSON。
// 原生壳处理完后必须以同一 id 调用 CzlHostReply, 否则发起方会一直等待。
typedef void (*CzlHostFn)(int64_t id, const char *kind, const char *payload);

// 启动内核 (读配置、开缓存库、恢复会话), 在后台队列调用。只有第一次调用生效, 返回时启动已完成。
void CzlStart(CzlEventFn ev, CzlHostFn host);

// 在 CzlStart 之前设置环境变量。调用时不能有别的线程在读写环境变量。
void CzlSetenv(char *key, char *value);

// 调界面方法: args 为参数数组的 JSON。成功时 *failed = 0, 返回结果 JSON;
// 失败时 *failed = 1, 返回 "<码> <英文>" 错误文本。返回值用 CzlFree 释放。
char *CzlCall(char *method, char *args, int *failed);

// 释放内核返回的字符串与字节。
void CzlFree(void *p);

// 答复内核的请求: reply 为 {"result": ...} 或 {"error": "<码> <英文>"}。
void CzlHostReply(int64_t id, char *reply);

// 程序回到前台。
void CzlResume(void);

// 系统交来的链接 (czlmail://、mailto:)。
void CzlOpenURL(char *url);

// 用户点开了本程序发出的通知, actionID 为发通知时给出的 actionId。
void CzlNotificationActivated(char *actionID);

// 处理一次 /czl-* 本地路径请求。url 为完整地址 (如 czl-local://app/czl-blob?...), 只取路径与查询;
// headers 为请求头 JSON 对象; body 目前忽略。状态码、响应头 JSON 与响应体经出参交回,
// *respHeaders 与 *respBody 用 CzlFree 释放 (响应体为空时 *respBody 为 NULL)。
void CzlServe(char *method, char *url, char *headers, void *body, int bodyLen,
              int *status, char **respHeaders, void **respBody, int *respLen);

#ifdef __cplusplus
}
#endif

#endif
