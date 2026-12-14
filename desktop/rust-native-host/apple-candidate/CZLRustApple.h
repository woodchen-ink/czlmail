#ifndef CZL_RUST_APPLE_BRIDGE_H
#define CZL_RUST_APPLE_BRIDGE_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct { uint8_t *data; size_t len; int32_t err; } CZLAppleBlob;
typedef struct { CZLAppleBlob contents; CZLAppleBlob mime; CZLAppleBlob csp; } CZLAppleResource;
int32_t CzlAppleStart(const uint8_t *,size_t);
CZLAppleBlob CzlApplePrepare(uint64_t,const uint8_t *,size_t);
void CzlAppleRevoke(uint64_t);
CZLAppleBlob CzlAppleCall(uint64_t,const uint8_t *,size_t,const uint8_t *,size_t,
    const uint8_t *,size_t,const uint8_t *,size_t,const uint8_t *,size_t);
CZLAppleResource CzlAppleAsset(const uint8_t *,size_t);
void CzlAppleFree(void *);
#ifdef __cplusplus
}
#endif
#endif

