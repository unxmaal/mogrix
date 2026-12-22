/*
  Simple DirectMedia Layer
  Copyright (C) 1997-2025 Sam Lantinga <slouken@libsdl.org>

  This software is provided 'as-is', without any express or implied
  warranty.  In no event will the authors be held liable for any damages
  arising from the use of this software.

  Permission is granted to anyone to use this software for any purpose,
  including commercial applications, and to alter it and redistribute it
  freely, subject to the following restrictions:

  1. The origin of this software must not be misrepresented; you must not
     claim that you wrote the original software. If you use this software
     in a product, an acknowledgment in the product documentation would be
     appreciated but is not required.
  2. Altered source versions must be plainly marked as such, and must not be
     misrepresented as being the original software.
  3. This notice may not be removed or altered from any source distribution.
*/
/* Added by mogrix; not part of SDL as released. */

#ifndef SDL_mogrixvideo_h_
#define SDL_mogrixvideo_h_

#include "../../SDL_internal.h"

/* The host protocol, version 1. Every message is 8 bytes, little-endian. */
#define MOGRIX_PROTOCOL_VERSION 1

/* From the app. */
#define MOGRIX_HELLO 1
#define MOGRIX_FRAME 2
/* From the host. */
#define MOGRIX_WELCOME 101
#define MOGRIX_RELEASE 102
#define MOGRIX_KEY     103
#define MOGRIX_WHEEL   104
#define MOGRIX_CLOSE   105
#define MOGRIX_VISIBLE 106

typedef struct
{
    Uint16 type;
    Uint16 a;
    Sint32 b;
} MOGRIX_Message;

/* The screen, and the two buffers of the shared memory. */
#define MOGRIX_WIDTH       480
#define MOGRIX_HEIGHT      360
#define MOGRIX_STRIDE      (MOGRIX_WIDTH * 4)
#define MOGRIX_BUFFER_SIZE (MOGRIX_STRIDE * MOGRIX_HEIGHT)
#define MOGRIX_MEMORY_SIZE (2 * MOGRIX_BUFFER_SIZE)

/* The bytes R, G, B and one that the host ignores, in memory order. */
#if SDL_BYTEORDER == SDL_LIL_ENDIAN
#define MOGRIX_PIXELFORMAT SDL_PIXELFORMAT_XBGR8888
#else
#define MOGRIX_PIXELFORMAT SDL_PIXELFORMAT_RGBX8888
#endif

#endif /* SDL_mogrixvideo_h_ */

/* vi: set ts=4 sw=4 expandtab: */
