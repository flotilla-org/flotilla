// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// wh_js_create, and the GPU parts of the consumer that stay in C: each
// platform's native media loop and its readiness check. The session itself
// is Rust (wheelhouse_jackstay.h). The loops use RAD's base layer
// (base_inc.h/.c earlier in the translation unit) for time and sleep.
#include "wheelhouse_jackstay.h"
#include <stdio.h>
#include <string.h>

#if OS_WINDOWS
#include "wheelhouse_jackstay_d3d11.c"
#define WH_JS_NATIVE wh_js_d3d11_run
#else
bool wh_js_readiness_alive(void *readiness_fence) {
  (void)readiness_fence;
  return true;
}
#if OS_MAC && defined(__OBJC__)
#include "wheelhouse_jackstay_macos.c"
#define WH_JS_NATIVE wh_js_macos_run
#else
#define WH_JS_NATIVE 0
#endif
#endif

WH_Jackstay *wh_js_create(WH_JS_Endpoint endpoint, WH_JS_Gpu gpu,
                          void (*wake)(void *), void *context) {
  if (ft_abi_version() != FT_ABI_VERSION)
    return 0;
  WH_JS_Layout layout = {sizeof(WH_JS_Endpoint), sizeof(WH_JS_Gpu),
                         sizeof(WH_JS_State), sizeof(WH_JS_Frame)};
  return wh_js_open(endpoint, gpu, WH_JS_NATIVE, wake, context, layout);
}
