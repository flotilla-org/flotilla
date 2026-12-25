// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef IOS_WINDOW_MANAGER_H
#define IOS_WINDOW_MANAGER_H

#pragma push_macro("internal")
#pragma push_macro("global")
#pragma push_macro("FileInfo")
#undef internal
#undef global
#define FileInfo MACOS_SDK_FileInfo
#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#import <QuartzCore/CAMetalLayer.h>
#undef FileInfo
#pragma pop_macro("FileInfo")
#pragma pop_macro("global")
#pragma pop_macro("internal")
#if defined(nil)
# undef nil
#endif

typedef struct IOS_WM_Window IOS_WM_Window;

// Draws Wheelhouse, inside the safe area, and hears its fingers and keys.
@interface IOS_WM_View : UIView
@end

@interface IOS_WM_ViewController : UIViewController
@end

@interface IOS_WM_AppDelegate : UIResponder<UIApplicationDelegate>
@end

@interface IOS_WM_SceneDelegate : UIResponder<UIWindowSceneDelegate>
@property(nonatomic, retain) UIWindow *window;
@end

struct IOS_WM_Window
{
  IOS_WM_Window *next;
  B32 shown; // the scene's view belongs to the first window alone
};

typedef struct IOS_WM_EventNode IOS_WM_EventNode;
struct IOS_WM_EventNode
{
  IOS_WM_EventNode *next;
  WM_Event event;
};

typedef struct IOS_WM_Finger IOS_WM_Finger;
struct IOS_WM_Finger
{
  UITouch *touch; // only while it is down
  U64 id;
};

typedef struct IOS_WM_State IOS_WM_State;
struct IOS_WM_State
{
  Arena *arena;
  WM_SystemInfo gfx_info;
  IOS_WM_Window *first_window;
  IOS_WM_EventNode *first_event;
  IOS_WM_EventNode *last_event;
  IOS_WM_EventNode *free_event;
  IOS_WM_Finger fingers[10];
  U64 touch_count;
  CFRunLoopSourceRef wake_source;
  B32 frame_ready;
  B32 key_is_down[WM_Key_COUNT];
  WM_Modifiers modifiers;
};

global IOS_WM_State *ios_wm_state = 0;
global IOS_WM_View *ios_wm_view = 0; // before wm_init: the scene makes it
global B32 ios_wm_in_background = 0;
global U32 ios_wm_wakeups = 0; // set from any thread

internal IOS_WM_Window *ios_wm_window_from_handle(WM_Window handle);
internal WM_Event *ios_wm_push_event(WM_EventKind kind);
internal B32 ios_wm_window_is_shown(WM_Window handle);
internal void ios_wm_send_frame_ready_event(void);

#endif // IOS_WINDOW_MANAGER_H
