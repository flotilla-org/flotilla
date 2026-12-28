// Copyright (c) Epic Games Tools
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef RENDER_STUB_H
#define RENDER_STUB_H

// What the display says of every window's next frame, for a test that paces
// frames.
global B32 r_stub_frame_ready = 1;
global B32 r_stub_frame_pending = 0;

#endif // RENDER_STUB_H
