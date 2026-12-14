/* Candidate-only Android JNI shim, separate from the original Go JNI
 * compilation. Java uses byte[] to preserve true UTF-8 through the ABI.
 * No secret, mail payload, or native error is logged here.
 */
#include <jni.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef int (*czl_host_fn)(int64_t, const uint8_t *, size_t, const uint8_t *, size_t);
typedef int (*czl_event_fn)(uint64_t, const uint8_t *, size_t, const uint8_t *, size_t);
typedef struct { uint8_t *data; size_t length; int32_t error; } czl_reply;
extern int CzlRustAndroidStart(const uint8_t *, size_t, czl_host_fn, czl_event_fn);
extern int CzlRustAndroidBind(uint64_t, const uint8_t *, size_t);
extern void CzlRustAndroidRevoke(uint64_t);
extern czl_reply CzlRustAndroidCall(uint64_t, const uint8_t *, size_t, const uint8_t *, size_t,
    const uint8_t *, size_t);
extern void CzlRustAndroidHostReply(uint64_t,int64_t,const uint8_t *,size_t);
extern int CzlRustAndroidResume(void);
extern int CzlRustAndroidDrain(uint64_t, const uint8_t *,size_t);
extern void CzlRustAndroidFree(void *);

static JavaVM *vm;
static jclass native_class;
static jmethodID on_host;
static jmethodID on_event;
static const size_t MAX_RPC = 36u << 20;
static const size_t MAX_REPLY = 1u << 20;
typedef struct { uint8_t *bytes; size_t len; } input;

static void wipe_free(input x) {
    volatile uint8_t *b = x.bytes;
    if (!b) return;
    for (size_t i = 0; i < x.len; ++i) b[i] = 0;
    free(x.bytes);
}

static int array(JNIEnv *env, jbyteArray java, size_t maximum, input *storage) {
    storage->bytes = NULL;
    storage->len = 0;
    if (java == NULL) return 0;
    jsize n = (*env)->GetArrayLength(env,java);
    if (n < 0 || (size_t)n > maximum) return 0;
    if (n == 0) return 1;
    uint8_t *out = (uint8_t *)malloc((size_t)n);
    if (!out) return 0;
    (*env)->GetByteArrayRegion(env,java,0,n,(jbyte *)out);
    if ((*env)->ExceptionCheck(env)) {
        wipe_free((input){out,(size_t)n});
        return 0;
    }
    *storage = (input){out,(size_t)n};
    return 1;
}
static jbyteArray java_bytes(JNIEnv *env,const uint8_t *value,size_t len) {
    if (len > MAX_REPLY || (len != 0 && !value)) return NULL;
    jbyteArray out = (*env)->NewByteArray(env,(jsize)len);
    if (out && len) (*env)->SetByteArrayRegion(env,out,0,(jsize)len,(const jbyte *)value);
    return out;
}
static JNIEnv *java_env(int *attached) {
    JNIEnv *env = NULL;
    *attached = 0;
    if (!vm) return NULL;
    jint state = (*vm)->GetEnv(vm,(void **)&env,JNI_VERSION_1_6);
    if (state == JNI_EDETACHED) {
        if ((*vm)->AttachCurrentThread(vm,&env,NULL) != JNI_OK) return NULL;
        *attached = 1;
    } else if (state != JNI_OK) return NULL;
    return env;
}
static int host_cb(int64_t id,const uint8_t *kind,size_t nk,const uint8_t *data,size_t nd) {
    int attached;
    JNIEnv *env = java_env(&attached);
    if (!env) return 0;
    jbyteArray a = java_bytes(env,kind,nk);
    jbyteArray b = (*env)->ExceptionCheck(env) ? NULL : java_bytes(env,data,nd);
    jboolean ok = JNI_FALSE;
    if (a && b && !(*env)->ExceptionCheck(env))
        ok = (*env)->CallStaticBooleanMethod(env,native_class,on_host,(jlong)id,a,b);
    if ((*env)->ExceptionCheck(env)) { (*env)->ExceptionClear(env); ok = JNI_FALSE; }
    if (a) (*env)->DeleteLocalRef(env,a);
    if (b) (*env)->DeleteLocalRef(env,b);
    if (attached) (*vm)->DetachCurrentThread(vm);
    return ok == JNI_TRUE;
}
static int event_cb(uint64_t epoch,const uint8_t *name,size_t nn,const uint8_t *args,size_t na) {
    int attached;
    JNIEnv *env = java_env(&attached);
    if (!env) return 0;
    jbyteArray a = java_bytes(env,name,nn);
    jbyteArray b = (*env)->ExceptionCheck(env) ? NULL : java_bytes(env,args,na);
    jboolean ok = JNI_FALSE;
    if (a && b && !(*env)->ExceptionCheck(env))
        ok = (*env)->CallStaticBooleanMethod(env,native_class,on_event,(jlong)epoch,a,b);
    if ((*env)->ExceptionCheck(env)) { (*env)->ExceptionClear(env); ok = JNI_FALSE; }
    if (a) (*env)->DeleteLocalRef(env,a);
    if (b) (*env)->DeleteLocalRef(env,b);
    if (attached) (*vm)->DetachCurrentThread(vm);
    return ok == JNI_TRUE;
}

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *owner,void *unused) {
    (void)unused;
    JNIEnv *env = NULL;
    if ((*owner)->GetEnv(owner,(void **)&env,JNI_VERSION_1_6) != JNI_OK) return JNI_ERR;
    jclass local = (*env)->FindClass(env,"net/czl/mail/core/CzlRustNative");
    if (!local) return JNI_ERR;
    on_host = (*env)->GetStaticMethodID(env,local,"onHost","(J[B[B)Z");
    on_event = (*env)->ExceptionCheck(env) ? NULL : (*env)->GetStaticMethodID(env,local,"onEvent","(J[B[B)Z");
    if (!on_host || !on_event) return JNI_ERR;
    native_class = (*env)->NewGlobalRef(env,local);
    (*env)->DeleteLocalRef(env,local);
    if (!native_class) return JNI_ERR;
    vm = owner;
    return JNI_VERSION_1_6;
}
JNIEXPORT jboolean JNICALL Java_net_czl_mail_core_CzlRustNative_startNative(JNIEnv *env,jclass cls,jbyteArray data) {
    (void)cls;
    input config;
    if (!array(env,data,256u<<10,&config)) return JNI_FALSE;
    int ok = CzlRustAndroidStart(config.bytes,config.len,host_cb,event_cb);
    wipe_free(config);
    return ok ? JNI_TRUE : JNI_FALSE;
}
JNIEXPORT jboolean JNICALL Java_net_czl_mail_core_CzlRustNative_bindNative(JNIEnv *env,jclass cls,jlong epoch,jbyteArray token) {
    (void)cls;
    input nonce;
    if (epoch<=0 || !array(env,token,32,&nonce)) return JNI_FALSE;
    int ok = nonce.len==32 && CzlRustAndroidBind((uint64_t)epoch,nonce.bytes,nonce.len);
    wipe_free(nonce);
    return ok ? JNI_TRUE : JNI_FALSE;
}
JNIEXPORT jbyteArray JNICALL Java_net_czl_mail_core_CzlRustNative_callNative(JNIEnv *env,jclass cls,jlong epoch,
    jbyteArray token,jbyteArray method,jbyteArray args) {
    (void)cls;
    input nonce={0},m={0},a={0};
    czl_reply native={0};
    if (epoch<=0 || !array(env,token,32,&nonce) || nonce.len!=32 ||
        !array(env,method,80,&m) || !array(env,args,MAX_RPC,&a)) {
        wipe_free(nonce);wipe_free(m);wipe_free(a);return NULL;
    }
    native = CzlRustAndroidCall((uint64_t)epoch,nonce.bytes,nonce.len,m.bytes,m.len,a.bytes,a.len);
    wipe_free(nonce);wipe_free(m);wipe_free(a);
    jbyteArray out = NULL;
    if (native.length <= MAX_RPC && (native.length == 0 || native.data)) {
        out = (*env)->NewByteArray(env,(jsize)(native.length+1));
        if (out) {
            const jbyte flag = native.error ? '1' : '0';
            (*env)->SetByteArrayRegion(env,out,0,1,&flag);
            if (!(*env)->ExceptionCheck(env) && native.length)
                (*env)->SetByteArrayRegion(env,out,1,(jsize)native.length,(const jbyte *)native.data);
        }
    }
    CzlRustAndroidFree(native.data);
    return out;
}
JNIEXPORT void JNICALL Java_net_czl_mail_core_CzlRustNative_revokeNative(JNIEnv *env,jclass cls,jlong epoch) {
    (void)env; (void)cls;
    if (epoch>0) CzlRustAndroidRevoke((uint64_t)epoch);
}
JNIEXPORT void JNICALL Java_net_czl_mail_core_CzlRustNative_hostReplyNative(JNIEnv *env,jclass cls,jlong g,jlong id,jbyteArray data) {
    (void)cls;
    input reply;
    if (g<=0 || id<=0 || !array(env,data,MAX_REPLY,&reply)) return;
    CzlRustAndroidHostReply((uint64_t)g,(int64_t)id,reply.bytes,reply.len);
    wipe_free(reply);
}
JNIEXPORT void JNICALL Java_net_czl_mail_core_CzlRustNative_resumeNative(JNIEnv *env,jclass cls) {
    (void)env; (void)cls;
    CzlRustAndroidResume();
}
JNIEXPORT void JNICALL Java_net_czl_mail_core_CzlRustNative_drainNative(JNIEnv *env,jclass cls,jlong epoch,jbyteArray token) {
    (void)cls;
    input nonce;
    if (epoch<=0 || !array(env,token,32,&nonce)) return;
    if (nonce.len==32) CzlRustAndroidDrain((uint64_t)epoch,nonce.bytes,nonce.len);
    wipe_free(nonce);
}

