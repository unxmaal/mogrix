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
/* Added by mogrix; not part of SDL as released. Its shape is that of
   ../dummy/. */
#include "../../SDL_internal.h"

#ifdef SDL_VIDEO_DRIVER_MOGRIX

/* The video driver for apps on the mogrix player. The host hands the app a
   socket (MOGRIX_HOST_FD) and the memory of two screen buffers (MOGRIX_FB_FD).
   The app draws into a buffer it owns and sends FRAME; the buffer is the
   host's until RELEASE. CLOSE, or the loss of the host, is SDL_QUIT. After
   VISIBLE 0 no frame is sent until VISIBLE 1. */

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

#include "SDL_hints.h"
#include "SDL_timer.h"
#include "SDL_video.h"
#include "../SDL_sysvideo.h"
#include "../../events/SDL_keyboard_c.h"
#include "../../events/SDL_mouse_c.h"
#include "../../events/SDL_events_c.h"

#include "SDL_mogrixvideo.h"

#define MOGRIX_DRIVER_NAME    "mogrix"
#define MOGRIX_SURFACE        "_SDL_MogrixSurface"
#define MOGRIX_WELCOME_LIMIT  5000 /* ms */
#define MOGRIX_RELEASE_LIMIT  100  /* ms */
/* The longest that drawing takes while hidden, so that a program that draws
   all the time does little. */
#define MOGRIX_HIDDEN_WAIT    100  /* ms */
/* Once the host is gone, SDL_QUIT comes again this often, for a program that
   threw it away: nothing else can end it. */
#define MOGRIX_QUIT_AGAIN     2000 /* ms */
/* The most clicks that one WHEEL message counts for. In a menu each is two
   events, and SDL's queue holds 65535. */
#define MOGRIX_WHEEL_LIMIT    100
/* In relative mouse mode, the pixels that a click moves the mouse:
   MOGRIX_WHEEL_PIXELS, from 1 to the most, or else the default. */
#define MOGRIX_PIXELS_DEFAULT 16
#define MOGRIX_PIXELS_MOST    480
/* A click counts for more the more clicks the same way, itself included, came
   in the last MOGRIX_SPIN_TIME ms. */
#define MOGRIX_SPIN_TIME      200
#define MOGRIX_SPIN_CLICKS    5 /* and more count no further */

/* The host asks for the app's sound to stop. */
#define MOGRIX_QUIET 107

/* The buttons that KEY names. */
#define MOGRIX_SELECT     1
#define MOGRIX_BACK       2
#define MOGRIX_PLAY_PAUSE 3
#define MOGRIX_NEXT       4
#define MOGRIX_PREVIOUS   5

/* A message, and when it was read. */
typedef struct
{
    MOGRIX_Message message;
    Uint64 read;
} MOGRIX_Queued;

/* The connection to the host. The descriptors are inherited and cannot be had
   again, so it outlives SDL_VideoQuit and ends with the process. All of this
   is used from the video thread only, except that any thread may write to
   `wakeup`, which is not changed once it is made. */
static struct
{
    int sock;
    int wakeup;         /* an eventfd, which ends a wait for events */
    Uint8 *memory;      /* NULL until connected */
    SDL_bool failed;    /* the connection could not be made */
    SDL_bool welcomed;
    SDL_bool gone;      /* nothing more can be sent or will come */
    SDL_bool held[2];   /* the buffers that are the host's */
    int sent;           /* 1 + the buffer of the last frame, or 0 */

    SDL_bool hidden;      /* by the last VISIBLE read */
    SDL_bool told_hidden; /* by the last one the program has been told of */
    SDL_bool repaint;     /* the last frame is to be sent again */
    Uint64 quit_again;    /* when a lost host is next SDL_QUIT */

    int wheel_pixels;
    /* The spin of the wheel in relative mode: when its last clicks were read,
       oldest first, which way it goes, and the quarters of a pixel that are
       not yet moved. */
    Uint64 spin[MOGRIX_SPIN_CLICKS];
    int spins, spin_way, spin_rest;
    /* What the down of Select was delivered as, so that the up is the same
       though the mode may have changed. */
    enum
    {
        MOGRIX_SELECT_UP,
        MOGRIX_SELECT_RETURN,
        MOGRIX_SELECT_BUTTON
    } select;

    /* Messages read and not yet handled by PumpEvents. */
    MOGRIX_Queued *queue;
    int queued, handled, capacity;
    int queued_before; /* what was queued when drawing began */

    /* The newest picture, when it could not be sent. */
    SDL_bool has_pending;
    Uint8 pending[MOGRIX_BUFFER_SIZE];
} mogrix;

/* The connection */

static void MOGRIX_Send(Uint16 type, Uint16 a)
{
    MOGRIX_Message message;
    ssize_t sent;

    if (mogrix.gone) {
        return;
    }
    message.type = SDL_SwapLE16(type);
    message.a = SDL_SwapLE16(a);
    message.b = 0;
    do {
        sent = send(mogrix.sock, &message, sizeof(message),
                    MSG_DONTWAIT | MSG_NOSIGNAL);
    } while (sent < 0 && errno == EINTR);

    /* At most HELLO, or a FRAME for each buffer, is ever unread, so a send
       that would block means a host that cannot be talked to. */
    if (sent != (ssize_t)sizeof(message)) {
        mogrix.gone = SDL_TRUE;
    }
}

static void MOGRIX_Enqueue(const MOGRIX_Message *message)
{
    if (mogrix.queued == mogrix.capacity) {
        const int capacity = mogrix.capacity ? mogrix.capacity * 2 : 32;
        MOGRIX_Queued *queue = (MOGRIX_Queued *)SDL_realloc(mogrix.queue, capacity * sizeof(*queue));

        if (!queue) {
            SDL_OutOfMemory();
            mogrix.gone = SDL_TRUE; /* input would be lost */
            return;
        }
        mogrix.queue = queue;
        mogrix.capacity = capacity;
    }
    mogrix.queue[mogrix.queued].message = *message;
    mogrix.queue[mogrix.queued++].read = SDL_GetTicks64();
}

/* Take every waiting message, without blocking. RELEASE and WELCOME take
   effect here; the others are kept for PumpEvents. */
static void MOGRIX_Receive(void)
{
    while (!mogrix.gone) {
        Uint8 data[sizeof(MOGRIX_Message) + 1];
        MOGRIX_Message message;
        const ssize_t size = recv(mogrix.sock, data, sizeof(data), MSG_DONTWAIT);

        if (size < 0) {
            if (errno == EINTR || errno == ECONNRESET) {
                continue; /* a reset is told once, before what was sent */
            }
            if (errno != EAGAIN && errno != EWOULDBLOCK) {
                mogrix.gone = SDL_TRUE;
            }
            return;
        }
        if (size != (ssize_t)sizeof(message)) {
            mogrix.gone = SDL_TRUE; /* end of file, or not our protocol */
            return;
        }
        SDL_memcpy(&message, data, sizeof(message));
        message.type = SDL_SwapLE16(message.type);
        message.a = SDL_SwapLE16(message.a);
        message.b = (Sint32)SDL_SwapLE32((Uint32)message.b);

        if (message.type == MOGRIX_RELEASE && message.a < 2) {
            mogrix.held[message.a] = SDL_FALSE;
        } else if (message.type == MOGRIX_WELCOME && message.a == MOGRIX_PROTOCOL_VERSION) {
            mogrix.welcomed = SDL_TRUE;
        } else {
            /* This takes effect here too, for a program that draws before it
               looks at its events. */
            if (message.type == MOGRIX_VISIBLE) {
                /* The host may have painted over the screen meanwhile. */
                if (mogrix.hidden && message.b != 0 && mogrix.sent) {
                    mogrix.repaint = SDL_TRUE;
                }
                mogrix.hidden = message.b == 0 ? SDL_TRUE : SDL_FALSE;
            }
            MOGRIX_Enqueue(&message);
        }
    }
}

static int MOGRIX_FreeBuffer(void)
{
    if (!mogrix.held[0]) {
        return 0;
    }
    return mogrix.held[1] ? -1 : 1;
}

static SDL_bool MOGRIX_IsWelcomed(void)
{
    return mogrix.welcomed;
}

static SDL_bool MOGRIX_HasFreeBuffer(void)
{
    return MOGRIX_FreeBuffer() >= 0 ? SDL_TRUE : SDL_FALSE;
}

/* Read messages until `done`, the host is gone or `limit` ms have passed. */
static void MOGRIX_WaitFor(SDL_bool (*done)(void), Uint32 limit)
{
    const Uint64 end = SDL_GetTicks64() + limit;

    for (;;) {
        struct pollfd descriptor;
        Uint64 now;

        MOGRIX_Receive();
        now = SDL_GetTicks64();
        if (done() || mogrix.gone || now >= end) {
            return;
        }
        descriptor.fd = mogrix.sock;
        descriptor.events = POLLIN;
        descriptor.revents = 0;
        /* Interrupted or not, the loop looks again. */
        (void)poll(&descriptor, 1, (int)(end - now));
    }
}

static SDL_bool MOGRIX_HasNewMessage(void)
{
    return mogrix.queued > mogrix.queued_before ? SDL_TRUE : SDL_FALSE;
}

/* The number in an environment variable, if it is that of an open descriptor,
   and otherwise -1. */
static int MOGRIX_Descriptor(const char *name)
{
    const char *text = SDL_getenv(name);
    int number = 0;

    if (!text || !*text) {
        return -1;
    }
    for (; *text; ++text) {
        if (*text < '0' || *text > '9' || number > 100000) {
            return -1;
        }
        number = number * 10 + (*text - '0');
    }
    return fcntl(number, F_GETFD) < 0 ? -1 : number;
}

/* Whether there is a host: both descriptors, and each of the right kind. */
static SDL_bool MOGRIX_FindHost(int *sock, int *memory)
{
    struct stat info;
    int type = 0;
    socklen_t length = sizeof(type);

    *sock = MOGRIX_Descriptor("MOGRIX_HOST_FD");
    *memory = MOGRIX_Descriptor("MOGRIX_FB_FD");
    if (*sock < 0 || *memory < 0) {
        return SDL_FALSE;
    }
    if (getsockopt(*sock, SOL_SOCKET, SO_TYPE, &type, &length) < 0 ||
        type != SOCK_SEQPACKET) {
        return SDL_FALSE;
    }
    if (fstat(*memory, &info) < 0 || info.st_size != MOGRIX_MEMORY_SIZE) {
        return SDL_FALSE;
    }
    return SDL_TRUE;
}

static int MOGRIX_WheelPixels(void)
{
    const char *text = SDL_getenv("MOGRIX_WHEEL_PIXELS");
    int number = 0;

    if (!text) {
        return MOGRIX_PIXELS_DEFAULT;
    }
    for (; *text; ++text) {
        if (*text < '0' || *text > '9') {
            return MOGRIX_PIXELS_DEFAULT;
        }
        number = number * 10 + (*text - '0');
        if (number > MOGRIX_PIXELS_MOST) {
            return MOGRIX_PIXELS_DEFAULT;
        }
    }
    return number ? number : MOGRIX_PIXELS_DEFAULT;
}

/* Map the memory, send HELLO and wait for WELCOME. */
static int MOGRIX_Connect(void)
{
    int sock, memory;
    void *mapped;

    if (mogrix.memory) {
        return 0; /* connected before, and HELLO is sent only once */
    }
    if (!MOGRIX_FindHost(&sock, &memory)) {
        return SDL_SetError("mogrix: there is no host");
    }
    /* A child must not hold the connection. */
    if (fcntl(sock, F_SETFD, FD_CLOEXEC) < 0 ||
        fcntl(memory, F_SETFD, FD_CLOEXEC) < 0) {
        return SDL_SetError("mogrix: cannot set close-on-exec: %s", strerror(errno));
    }
    mogrix.wakeup = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
    if (mogrix.wakeup < 0) {
        return SDL_SetError("mogrix: cannot make an eventfd: %s", strerror(errno));
    }
    mapped = mmap(NULL, MOGRIX_MEMORY_SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, memory, 0);
    if (mapped == MAP_FAILED) {
        close(mogrix.wakeup);
        return SDL_SetError("mogrix: cannot map the screen buffers: %s", strerror(errno));
    }
    mogrix.memory = (Uint8 *)mapped;
    mogrix.sock = sock;
    mogrix.wheel_pixels = MOGRIX_WheelPixels();

    MOGRIX_Send(MOGRIX_HELLO, MOGRIX_PROTOCOL_VERSION);
    MOGRIX_WaitFor(MOGRIX_IsWelcomed, MOGRIX_WELCOME_LIMIT);

    /* The mapping stays without the memory's descriptor. */
    close(memory);
    if (!mogrix.welcomed) {
        munmap(mogrix.memory, MOGRIX_MEMORY_SIZE);
        mogrix.memory = NULL;
        close(sock);
        close(mogrix.wakeup);
        /* The numbers may now come to mean something else. */
        mogrix.failed = SDL_TRUE;
        return SDL_SetError("mogrix: no WELCOME from the host");
    }
    return 0;
}

/* Frames */

static void MOGRIX_Submit(int buffer)
{
    mogrix.held[buffer] = SDL_TRUE;
    mogrix.sent = 1 + buffer;
    /* Nothing older may follow. */
    mogrix.has_pending = SDL_FALSE;
    mogrix.repaint = SDL_FALSE;
    MOGRIX_Send(MOGRIX_FRAME, (Uint16)buffer);
}

/* Send the picture that had to wait, if there now is a buffer for it. Failing
   that, send the last frame again if it is due: it is still in its buffer. */
static void MOGRIX_Flush(void)
{
    const int buffer = MOGRIX_FreeBuffer();

    if (mogrix.hidden) {
        return;
    }
    if (mogrix.has_pending) {
        if (buffer >= 0) {
            SDL_memcpy(mogrix.memory + buffer * MOGRIX_BUFFER_SIZE, mogrix.pending,
                       MOGRIX_BUFFER_SIZE);
            MOGRIX_Submit(buffer);
        }
    } else if (mogrix.repaint && !mogrix.held[mogrix.sent - 1]) {
        MOGRIX_Submit(mogrix.sent - 1);
    }
}

/* The whole screen: the surface's top left, clipped, and black around it. */
static void MOGRIX_Compose(Uint8 *screen, const SDL_Surface *surface)
{
    const int width = SDL_min(surface->w, MOGRIX_WIDTH) * 4;
    const int height = SDL_min(surface->h, MOGRIX_HEIGHT);
    int y;

    for (y = 0; y < height; ++y) {
        Uint8 *row = screen + y * MOGRIX_STRIDE;

        SDL_memcpy(row, (const Uint8 *)surface->pixels + y * surface->pitch, width);
        SDL_memset(row + width, 0, MOGRIX_STRIDE - width);
    }
    SDL_memset(screen + height * MOGRIX_STRIDE, 0,
               (MOGRIX_HEIGHT - height) * MOGRIX_STRIDE);
}

static int MOGRIX_CreateWindowFramebuffer(_THIS, SDL_Window *window, Uint32 *format, void **pixels, int *pitch)
{
    SDL_Surface *surface;
    int w, h;

    (void)_this;
    SDL_FreeSurface((SDL_Surface *)SDL_SetWindowData(window, MOGRIX_SURFACE, NULL));

    SDL_GetWindowSizeInPixels(window, &w, &h);
    surface = SDL_CreateRGBSurfaceWithFormat(0, w, h, 0, MOGRIX_PIXELFORMAT);
    if (!surface) {
        return -1;
    }
    SDL_SetWindowData(window, MOGRIX_SURFACE, surface);
    *format = MOGRIX_PIXELFORMAT;
    *pixels = surface->pixels;
    *pitch = surface->pitch;
    return 0;
}

/* The rectangles are not used: the other buffer holds an older picture, so
   every frame is complete. */
static int MOGRIX_UpdateWindowFramebuffer(_THIS, SDL_Window *window, const SDL_Rect *rects, int numrects)
{
    SDL_Surface *surface = (SDL_Surface *)SDL_GetWindowData(window, MOGRIX_SURFACE);
    int buffer;

    (void)_this;
    (void)rects;
    (void)numrects;
    if (!surface) {
        return SDL_SetError("Couldn't find mogrix surface for window");
    }
    mogrix.queued_before = mogrix.queued;
    MOGRIX_Receive();
    if (!mogrix.hidden && !MOGRIX_HasFreeBuffer()) {
        MOGRIX_WaitFor(MOGRIX_HasFreeBuffer, MOGRIX_RELEASE_LIMIT);
    }
    if (mogrix.hidden) {
        /* Nothing can come from a host that is gone, so just sleep. */
        if (mogrix.gone) {
            SDL_Delay(MOGRIX_HIDDEN_WAIT);
        } else {
            MOGRIX_WaitFor(MOGRIX_HasNewMessage, MOGRIX_HIDDEN_WAIT);
        }
    }
    if (mogrix.gone) {
        return 0;
    }
    buffer = mogrix.hidden ? -1 : MOGRIX_FreeBuffer();
    if (buffer < 0) {
        /* The frame is dropped, but the program may draw no other, so the
           picture is kept for PumpEvents. It is copied now: the surface may
           be half drawn by then. */
        MOGRIX_Compose(mogrix.pending, surface);
        mogrix.has_pending = SDL_TRUE;
    } else {
        MOGRIX_Compose(mogrix.memory + buffer * MOGRIX_BUFFER_SIZE, surface);
        MOGRIX_Submit(buffer);
    }
    return 0;
}

static void MOGRIX_DestroyWindowFramebuffer(_THIS, SDL_Window *window)
{
    (void)_this;
    SDL_FreeSurface((SDL_Surface *)SDL_SetWindowData(window, MOGRIX_SURFACE, NULL));
}

/* Events */

/* In relative mouse mode, which is how a game is played, the wheel moves the
   mouse sideways and Select is its left button. Otherwise they are keys, for
   menus. */

/* The next click starts slow again. */
static void MOGRIX_EndSpin(void)
{
    mogrix.spins = 0;
    mogrix.spin_rest = 0;
}

/* The pixels that the clicks of one message move the mouse, which were read at
   `now`. A turn back, or no click for MOGRIX_SPIN_TIME, ends a spin. */
static int MOGRIX_Spin(int clicks, Uint64 now)
{
    /* In quarters of wheel_pixels, by the number of clicks. */
    static const int quarters[MOGRIX_SPIN_CLICKS] = { 4, 4, 7, 10, 12 };
    const int way = clicks > 0 ? 1 : -1;
    int left, old, total, moved;

    /* The clicks that are now too old, or all of them on a turn back. */
    for (old = 0; old < mogrix.spins &&
                  (way != mogrix.spin_way || now - mogrix.spin[old] >= MOGRIX_SPIN_TIME); ++old) {
    }
    mogrix.spin_way = way;
    if (old == mogrix.spins) {
        MOGRIX_EndSpin();
    } else {
        mogrix.spins -= old;
        SDL_memmove(mogrix.spin, mogrix.spin + old, mogrix.spins * sizeof(*mogrix.spin));
    }
    total = mogrix.spin_rest;
    for (left = SDL_abs(clicks); left > 0; --left) {
        if (mogrix.spins == MOGRIX_SPIN_CLICKS) {
            --mogrix.spins;
            SDL_memmove(mogrix.spin, mogrix.spin + 1, mogrix.spins * sizeof(*mogrix.spin));
        }
        mogrix.spin[mogrix.spins++] = now;
        total += quarters[mogrix.spins - 1] * mogrix.wheel_pixels;
    }
    moved = total / 4;
    mogrix.spin_rest = total % 4;
    return way * moved;
}

/* In relative mode, a message is one movement. In a menu, a click is a tap of
   Down, or of Up when turned back: a tap goes down and up in one PumpEvents,
   so SDL_GetKeyboardState never shows it, which does for menus, that read the
   events. */
static void MOGRIX_HandleWheel(Sint32 clicks, Uint64 read)
{
    const int limited = SDL_clamp(clicks, -MOGRIX_WHEEL_LIMIT, MOGRIX_WHEEL_LIMIT);
    const SDL_Scancode scancode = limited > 0 ? SDL_SCANCODE_DOWN : SDL_SCANCODE_UP;
    int taps;

    if (SDL_GetRelativeMouseMode()) {
        /* SDL may post an event for no movement. */
        if (limited) {
            SDL_SendMouseMotion(SDL_GetMouseFocus(), 0, 1,
                                MOGRIX_Spin(limited, read), 0);
        }
        return;
    }
    for (taps = SDL_abs(limited); taps > 0; --taps) {
        SDL_SendKeyboardKey(SDL_PRESSED, scancode);
        SDL_SendKeyboardKey(SDL_RELEASED, scancode);
    }
}

/* A second down is ignored: SDL would send a key again as a repeat, which a
   menu that does not look at `repeat` takes for another press. */
static void MOGRIX_HandleSelect(Sint32 down)
{
    /* The button is sent with no window, or SDL would take the mouse away from
       a window that it takes the pointer to be outside of. */
    if (down == 1 && mogrix.select == MOGRIX_SELECT_UP) {
        if (SDL_GetRelativeMouseMode()) {
            mogrix.select = MOGRIX_SELECT_BUTTON;
            SDL_SendMouseButton(NULL, 0, SDL_PRESSED, SDL_BUTTON_LEFT);
        } else {
            mogrix.select = MOGRIX_SELECT_RETURN;
            SDL_SendKeyboardKey(SDL_PRESSED, SDL_SCANCODE_RETURN);
        }
    } else if (down == 0) {
        if (mogrix.select == MOGRIX_SELECT_BUTTON) {
            SDL_SendMouseButton(NULL, 0, SDL_RELEASED, SDL_BUTTON_LEFT);
        } else if (mogrix.select == MOGRIX_SELECT_RETURN) {
            SDL_SendKeyboardKey(SDL_RELEASED, SDL_SCANCODE_RETURN);
        }
        mogrix.select = MOGRIX_SELECT_UP;
    }
}

/* A button that is one key, down and up as the button is. */
static void MOGRIX_HandleButton(SDL_Scancode scancode, Sint32 down)
{
    if (down == 1) {
        /* As for Select. */
        if (!SDL_GetKeyboardState(NULL)[scancode]) {
            SDL_SendKeyboardKey(SDL_PRESSED, scancode);
        }
    } else if (down == 0) {
        /* SDL drops the up of a key that is not down. */
        SDL_SendKeyboardKey(SDL_RELEASED, scancode);
    }
}

static void MOGRIX_HandleKey(Uint16 button, Sint32 down)
{
    if (button == MOGRIX_SELECT) {
        MOGRIX_HandleSelect(down);
    } else if (button == MOGRIX_BACK) {
        MOGRIX_HandleButton(SDL_SCANCODE_ESCAPE, down);
    } else if (button == MOGRIX_PLAY_PAUSE) {
        MOGRIX_HandleButton(SDL_SCANCODE_AUDIOPLAY, down);
    } else if (button == MOGRIX_NEXT) {
        MOGRIX_HandleButton(SDL_SCANCODE_AUDIONEXT, down);
    } else if (button == MOGRIX_PREVIOUS) {
        MOGRIX_HandleButton(SDL_SCANCODE_AUDIOPREV, down);
    }
}

/* QUIET is no button: it is a tap of the key that stops sound. */
static void MOGRIX_HandleQuiet(void)
{
    SDL_SendKeyboardKey(SDL_PRESSED, SDL_SCANCODE_AUDIOSTOP);
    SDL_SendKeyboardKey(SDL_RELEASED, SDL_SCANCODE_AUDIOSTOP);
}

/* Tell the program that it cannot be seen, or can again. The window events are
   pushed, as SDL_SendWindowEvent would leave fullscreen and change the window's
   size. */
static void MOGRIX_HandleVisible(_THIS, SDL_bool visible)
{
    const SDL_bool hidden = visible ? SDL_FALSE : SDL_TRUE;
    SDL_Window *window;

    if (hidden == mogrix.told_hidden) {
        return;
    }
    mogrix.told_hidden = hidden;
    if (hidden) {
        MOGRIX_EndSpin();
        /* The host may give no up for a button that is held now. */
        MOGRIX_HandleSelect(0);
        MOGRIX_HandleKey(MOGRIX_BACK, 0);
        MOGRIX_HandleKey(MOGRIX_PLAY_PAUSE, 0);
        MOGRIX_HandleKey(MOGRIX_NEXT, 0);
        MOGRIX_HandleKey(MOGRIX_PREVIOUS, 0);
    }
    if (SDL_GetEventState(SDL_WINDOWEVENT) != SDL_ENABLE) {
        return;
    }
    for (window = _this->windows; window; window = window->next) {
        SDL_Event event;

        SDL_zero(event);
        event.type = SDL_WINDOWEVENT;
        event.window.event = hidden ? SDL_WINDOWEVENT_HIDDEN : SDL_WINDOWEVENT_SHOWN;
        event.window.windowID = window->id;
        SDL_PushEvent(&event);
    }
}

static void MOGRIX_Quit(void)
{
    SDL_SendQuit();
    mogrix.quit_again = SDL_GetTicks64() + MOGRIX_QUIT_AGAIN;
}

static void MOGRIX_HandleMessage(_THIS, const MOGRIX_Queued *queued)
{
    const MOGRIX_Message *message = &queued->message;

    switch (message->type) {
    case MOGRIX_VISIBLE:
        MOGRIX_HandleVisible(_this, message->b != 0 ? SDL_TRUE : SDL_FALSE);
        break;
    case MOGRIX_CLOSE:
        MOGRIX_Quit();
        break;
    case MOGRIX_WHEEL:
        MOGRIX_HandleWheel(message->b, queued->read);
        break;
    case MOGRIX_KEY:
        MOGRIX_HandleKey(message->a, message->b);
        break;
    case MOGRIX_QUIET:
        MOGRIX_HandleQuiet();
        break;
    default:
        break;
    }
}

/* A game may look at the button only once a picture, so a Select that is up
   again at once would not be seen. Its up, and all that follows it, is left for
   the next PumpEvents. */
static SDL_bool MOGRIX_EndsPress(const MOGRIX_Message *message)
{
    return message->type == MOGRIX_KEY && message->a == MOGRIX_SELECT &&
           message->b == 0 && mogrix.select == MOGRIX_SELECT_BUTTON;
}

static void MOGRIX_PumpEvents(_THIS)
{
    SDL_bool pressed = SDL_FALSE; /* the button went down in this call */

    MOGRIX_Receive();
    while (mogrix.handled < mogrix.queued) {
        /* A copy: handling it may read more and move the queue. */
        const MOGRIX_Queued next = mogrix.queue[mogrix.handled];
        const SDL_bool was_down = mogrix.select == MOGRIX_SELECT_BUTTON;

        if (pressed && MOGRIX_EndsPress(&next.message)) {
            break;
        }
        ++mogrix.handled;
        MOGRIX_HandleMessage(_this, &next);
        if (!was_down && mogrix.select == MOGRIX_SELECT_BUTTON) {
            pressed = SDL_TRUE;
        }
    }
    mogrix.queued -= mogrix.handled;
    if (mogrix.queued) {
        SDL_memmove(mogrix.queue, mogrix.queue + mogrix.handled,
                    mogrix.queued * sizeof(*mogrix.queue));
    }
    mogrix.handled = 0;
    /* After what the host had sent. It is not due again at once after a
       CLOSE. */
    if (mogrix.gone && !mogrix.queued && SDL_GetTicks64() >= mogrix.quit_again) {
        MOGRIX_Quit();
    }
    MOGRIX_Flush();
}

/* Waiting. Without these two, SDL looks for events every millisecond. */

/* Sleep until the host sends something, SDL_PushEvent is called, a signal
   comes or `timeout` ms have passed, or for ever if it is -1. Returns 0 only
   when that time has passed, as SDL then gives up, and otherwise 1, and SDL
   looks again. */
static int MOGRIX_WaitEventTimeout(_THIS, int timeout)
{
    struct pollfd descriptors[2];
    SDL_bool cut_short = SDL_FALSE;
    int ready;

    (void)_this;
    /* What has arrived is not slept on: a message left in the queue, or an
       event that another thread pushed before it could see that we wait. */
    if (mogrix.queued || SDL_HasEvents(SDL_FIRSTEVENT, SDL_LASTEVENT)) {
        return 1;
    }
    /* A host that is gone leaves its socket readable for ever, and all that
       is left to come from it is the next SDL_QUIT. */
    if (mogrix.gone) {
        const Uint64 now = SDL_GetTicks64();
        const int left = mogrix.quit_again > now ? (int)(mogrix.quit_again - now) : 0;

        if (timeout < 0 || left < timeout) {
            timeout = left;
            cut_short = SDL_TRUE;
        }
    }
    descriptors[0].fd = mogrix.wakeup;
    descriptors[1].fd = mogrix.gone ? -1 : mogrix.sock;
    descriptors[0].events = descriptors[1].events = POLLIN;
    descriptors[0].revents = descriptors[1].revents = 0;

    ready = poll(descriptors, 2, timeout);
    if (ready < 0) {
        /* A signal may be an SDL_QUIT, which the next look makes. */
        return errno == EINTR ? 1 : SDL_SetError("mogrix: poll: %s", strerror(errno));
    }
    if (descriptors[0].revents) {
        Uint64 count;

        while (read(mogrix.wakeup, &count, sizeof(count)) < 0 && errno == EINTR) {
        }
    }
    return ready > 0 || cut_short ? 1 : 0;
}

static void MOGRIX_SendWakeupEvent(_THIS, SDL_Window *window)
{
    const Uint64 one = 1;

    (void)_this;
    (void)window;
    /* It cannot block, and if it is full it is readable already. */
    while (write(mogrix.wakeup, &one, sizeof(one)) < 0 && errno == EINTR) {
    }
}

/* The device */

/* With this, SDL offers relative mouse mode. There is nothing to do for it but
   to end a spin of the wheel: a WarpMouse instead would make SDL take the warp
   hint, and warp. */
static int MOGRIX_SetRelativeMouseMode(SDL_bool enabled)
{
    (void)enabled;
    MOGRIX_EndSpin();
    return 0;
}

static int MOGRIX_VideoInit(_THIS)
{
    SDL_DisplayMode mode;

    if (MOGRIX_Connect() < 0) {
        return -1;
    }
    SDL_zero(mode);
    mode.format = MOGRIX_PIXELFORMAT;
    mode.w = MOGRIX_WIDTH;
    mode.h = MOGRIX_HEIGHT;
    mode.refresh_rate = 60;
    if (SDL_AddBasicVideoDisplay(&mode) < 0) {
        return -1;
    }
    SDL_AddDisplayMode(&_this->displays[0], &mode);
    /* SDL clears its mouse before each VideoInit. */
    SDL_GetMouse()->SetRelativeMouseMode = MOGRIX_SetRelativeMouseMode;
    return 0;
}

static void MOGRIX_VideoQuit(_THIS)
{
    /* The connection stays, for the next SDL_VideoInit. */
    (void)_this;
}

static int MOGRIX_CreateSDLWindow(_THIS, SDL_Window *window)
{
    (void)_this;
    MOGRIX_EndSpin();
    SDL_SetMouseFocus(window);
    SDL_SetKeyboardFocus(window);
    return 0;
}

static void MOGRIX_DeleteDevice(SDL_VideoDevice *device)
{
    SDL_free(device);
}

static SDL_VideoDevice *MOGRIX_CreateDevice(void)
{
    SDL_VideoDevice *device;
    int sock, memory;

    if (mogrix.failed || (!mogrix.memory && !MOGRIX_FindHost(&sock, &memory))) {
        return NULL;
    }
    device = (SDL_VideoDevice *)SDL_calloc(1, sizeof(SDL_VideoDevice));
    if (!device) {
        SDL_OutOfMemory();
        return NULL;
    }
    /* There is no GPU: never try a texture framebuffer. */
    device->is_dummy = SDL_TRUE;

    device->VideoInit = MOGRIX_VideoInit;
    device->VideoQuit = MOGRIX_VideoQuit;
    device->PumpEvents = MOGRIX_PumpEvents;
    device->WaitEventTimeout = MOGRIX_WaitEventTimeout;
    device->SendWakeupEvent = MOGRIX_SendWakeupEvent;
    device->CreateSDLWindow = MOGRIX_CreateSDLWindow;
    device->CreateWindowFramebuffer = MOGRIX_CreateWindowFramebuffer;
    device->UpdateWindowFramebuffer = MOGRIX_UpdateWindowFramebuffer;
    device->DestroyWindowFramebuffer = MOGRIX_DestroyWindowFramebuffer;
    device->free = MOGRIX_DeleteDevice;
    return device;
}

VideoBootStrap MOGRIX_bootstrap = {
    MOGRIX_DRIVER_NAME, "SDL mogrix player video driver",
    MOGRIX_CreateDevice,
    NULL /* no ShowMessageBox implementation */
};

#endif /* SDL_VIDEO_DRIVER_MOGRIX */

/* vi: set ts=4 sw=4 expandtab: */
