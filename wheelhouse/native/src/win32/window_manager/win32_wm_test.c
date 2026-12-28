// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

internal WM_Key
w32_wm_test_source_key(LPARAM lparam)
{
  return w32_wm_source_key_from_char_lparam(lparam);
}

internal B32
w32_wm_test_app_inactive(void)
{
  return w32_wm_state->app_inactive;
}
