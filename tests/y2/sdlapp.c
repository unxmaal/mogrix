/* A small SDL program for the tests of the mogrix video driver.
 *
 * The first argument chooses a mode; each mode is a function in `modes` below.
 * It reports on standard output, one fact per line, and exits with 0 when all
 * its SDL calls worked. A failure prints a line that starts with "error:".
 */
#include <SDL.h>

#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

/* The mark is this many pixels square. */
#define MARK 40

/* The longest a mode waits for something from the test, in ms. */
#define PATIENCE 5000

static void fail(const char *what)
{
    printf("error: %s: %s\n", what, SDL_GetError());
    exit(1);
}

static void start_video(void)
{
    if (SDL_Init(SDL_INIT_VIDEO) < 0) {
        fail("SDL_Init");
    }
    printf("driver %s\n", SDL_GetCurrentVideoDriver());
}

static SDL_Window *open_window(int w, int h, Uint32 flags)
{
    SDL_Window *window = SDL_CreateWindow("sdlapp", SDL_WINDOWPOS_CENTERED,
                                          SDL_WINDOWPOS_CENTERED, w, h, flags);
    if (!window) {
        fail("SDL_CreateWindow");
    }
    return window;
}

static SDL_Surface *surface_of(SDL_Window *window)
{
    SDL_Surface *surface = SDL_GetWindowSurface(window);
    if (!surface) {
        fail("SDL_GetWindowSurface");
    }
    return surface;
}

static void fill(SDL_Surface *surface, int x, int y, int w, int h,
                 Uint8 r, Uint8 g, Uint8 b)
{
    SDL_Rect rect;

    rect.x = x;
    rect.y = y;
    rect.w = w;
    rect.h = h;
    if (SDL_FillRect(surface, &rect, SDL_MapRGB(surface->format, r, g, b)) < 0) {
        fail("SDL_FillRect");
    }
}

static void fill_all(SDL_Surface *surface, Uint8 r, Uint8 g, Uint8 b)
{
    fill(surface, 0, 0, surface->w, surface->h, r, g, b);
}

static void present(SDL_Window *window)
{
    if (SDL_UpdateWindowSurface(window) < 0) {
        fail("SDL_UpdateWindowSurface");
    }
}

/* Take events for this long, so that the driver can do its work. */
static void pump_for(Uint32 ms)
{
    Uint32 start = SDL_GetTicks();
    SDL_Event event;

    while (SDL_GetTicks() - start < ms) {
        while (SDL_PollEvent(&event)) {
            /* A mode that reports events prints them here. */
        }
        SDL_Delay(5);
    }
}

static void mode_display(void)
{
    SDL_DisplayMode mode;
    SDL_Window *window;
    int w, h;

    start_video();
    if (SDL_GetCurrentDisplayMode(0, &mode) < 0) {
        fail("SDL_GetCurrentDisplayMode");
    }
    printf("displays %d modes %d\n", SDL_GetNumVideoDisplays(),
           SDL_GetNumDisplayModes(0));
    printf("display %dx%d bits %d\n", mode.w, mode.h,
           (int)SDL_BITSPERPIXEL(mode.format) == 24 ? 32 : (int)SDL_BITSPERPIXEL(mode.format));
    printf("bytes per pixel %d\n", (int)SDL_BYTESPERPIXEL(mode.format));
    printf("close on exec %d %d\n",
           fcntl(atoi(getenv("MOGRIX_HOST_FD")), F_GETFD) & FD_CLOEXEC,
           fcntl(atoi(getenv("MOGRIX_FB_FD")), F_GETFD) & FD_CLOEXEC);

    /* As LBreakoutHD makes a fullscreen window. */
    window = SDL_CreateWindow("sdlapp", 0, 0, 0, 0, 0);
    if (!window || SDL_SetWindowFullscreen(window, SDL_WINDOW_FULLSCREEN_DESKTOP) < 0) {
        fail("fullscreen window");
    }
    SDL_GetWindowSize(window, &w, &h);
    printf("fullscreen %dx%d\n", w, h);
    printf("keyboard focus %d mouse focus %d\n",
           SDL_GetKeyboardFocus() == window, SDL_GetMouseFocus() == window);
    SDL_Quit();
}

/* Red, green and blue in three corners of a grey picture. */
static void mode_corners(void)
{
    SDL_Window *window;
    SDL_Surface *surface;

    start_video();
    window = open_window(480, 360, 0);
    surface = surface_of(window);
    fill_all(surface, 10, 20, 30);
    fill(surface, 0, 0, MARK, MARK, 255, 0, 0);
    fill(surface, surface->w - MARK, 0, MARK, MARK, 0, 255, 0);
    fill(surface, 0, surface->h - MARK, MARK, MARK, 0, 0, 255);
    present(window);
    SDL_Quit();
}

/* A window of the size given, grey with a red mark at its top left and a
   green one at its bottom right. */
static void mode_size(int w, int h)
{
    SDL_Window *window;
    SDL_Surface *surface;

    start_video();
    window = open_window(w, h, 0);
    surface = surface_of(window);
    printf("surface %dx%d\n", surface->w, surface->h);
    fill_all(surface, 10, 20, 30);
    fill(surface, 0, 0, MARK, MARK, 255, 0, 0);
    fill(surface, w - MARK, h - MARK, MARK, MARK, 0, 255, 0);
    present(window);
    SDL_Quit();
}

static void mode_small(void)
{
    mode_size(200, 100);
}

static void mode_large(void)
{
    mode_size(640, 480);
}

/* A small window after a full one has been drawn into both buffers. */
static void mode_shrink(void)
{
    SDL_Window *window;
    int n;

    start_video();
    window = open_window(480, 360, 0);
    for (n = 0; n < 2; n++) {
        fill_all(surface_of(window), 255, 0, 0);
        present(window);
    }
    SDL_DestroyWindow(window);
    window = open_window(200, 100, 0);
    printf("small\n");
    fill_all(surface_of(window), 0, 255, 0);
    present(window);
    SDL_Quit();
}

/* The corners again, drawn as LBreakoutHD draws: an accelerated renderer is
   asked for, and the picture goes through a target texture. */
static void mode_renderer(void)
{
    SDL_Window *window;
    SDL_Renderer *renderer;
    SDL_RendererInfo info;
    SDL_Texture *texture;
    SDL_Rect red = { 0, 0, MARK, MARK };
    SDL_Rect green = { 480 - MARK, 0, MARK, MARK };
    SDL_Rect blue = { 0, 360 - MARK, MARK, MARK };

    start_video();
    window = open_window(480, 360, 0);
    renderer = SDL_CreateRenderer(window, -1, SDL_RENDERER_ACCELERATED);
    if (!renderer || SDL_GetRendererInfo(renderer, &info) < 0) {
        fail("SDL_CreateRenderer");
    }
    printf("renderer %s\n", info.name);
    texture = SDL_CreateTexture(renderer, SDL_PIXELFORMAT_RGBA8888,
                                SDL_TEXTUREACCESS_TARGET, 480, 360);
    if (!texture || SDL_SetRenderTarget(renderer, texture) < 0) {
        fail("target texture");
    }
    SDL_SetRenderDrawColor(renderer, 10, 20, 30, 255);
    SDL_RenderClear(renderer);
    SDL_SetRenderDrawColor(renderer, 255, 0, 0, 255);
    SDL_RenderFillRect(renderer, &red);
    SDL_SetRenderDrawColor(renderer, 0, 255, 0, 255);
    SDL_RenderFillRect(renderer, &green);
    SDL_SetRenderDrawColor(renderer, 0, 0, 255, 255);
    SDL_RenderFillRect(renderer, &blue);
    if (SDL_SetRenderTarget(renderer, NULL) < 0 ||
        SDL_RenderCopy(renderer, texture, NULL, NULL) < 0) {
        fail("SDL_RenderCopy");
    }
    SDL_RenderPresent(renderer);
    SDL_Quit();
}

/* A new colour all the time, for 3 seconds. */
static void mode_animate(void)
{
    SDL_Window *window;
    Uint32 start;
    int n = 0;

    start_video();
    window = open_window(480, 360, 0);
    start = SDL_GetTicks();
    while (SDL_GetTicks() - start < 3000) {
        n++;
        fill_all(surface_of(window), (Uint8)n, (Uint8)(n >> 8), 77);
        present(window);
        printf("drew %d\n", n);
        pump_for(20);
    }
    SDL_Quit();
}

/* A full picture, and then an update of one small rectangle of it. */
static void mode_partial(void)
{
    SDL_Window *window;
    SDL_Surface *surface;
    SDL_Rect rect = { 100, 100, 10, 10 };

    start_video();
    window = open_window(480, 360, 0);
    surface = surface_of(window);
    fill_all(surface, 10, 20, 30);
    present(window);
    fill(surface, rect.x, rect.y, rect.w, rect.h, 255, 0, 0);
    if (SDL_UpdateWindowSurfaceRects(window, &rect, 1) < 0) {
        fail("SDL_UpdateWindowSurfaceRects");
    }
    SDL_Quit();
}

/* Red, green, blue, and then no more drawing. */
static void mode_stops(void)
{
    SDL_Window *window;
    SDL_Surface *surface;

    start_video();
    window = open_window(480, 360, 0);
    surface = surface_of(window);
    fill_all(surface, 255, 0, 0);
    present(window);
    fill_all(surface, 0, 255, 0);
    present(window);
    fill_all(surface, 0, 0, 255);
    present(window);
    /* Drawn but never presented, so never to be seen. */
    fill_all(surface, 255, 255, 0);
    printf("stopped\n");
    pump_for(3000);
    SDL_Quit();
}

/* A new window, and then the video system quit and started again, as a game
   that changes its mode may do. Each picture has a colour of its own. */
static void mode_reinit(void)
{
    SDL_Window *window;

    start_video();
    window = open_window(480, 360, 0);
    fill_all(surface_of(window), 255, 0, 0);
    present(window);
    SDL_DestroyWindow(window);
    SDL_Quit();

    start_video();
    window = open_window(480, 360, 0);
    fill_all(surface_of(window), 0, 255, 0);
    present(window);
    SDL_Quit();
}

/* Draws on after the test has closed the player's end of the socket. */
static void mode_hostgone(void)
{
    SDL_Window *window;
    int n;

    start_video();
    window = open_window(480, 360, 0);
    fill_all(surface_of(window), 255, 0, 0);
    present(window);
    printf("presented\n");
    for (n = 0; n < 40; n++) {
        pump_for(20);
        fill_all(surface_of(window), 0, (Uint8)n, 0);
        present(window);
    }
    printf("still here\n");
    SDL_Quit();
}

static void print_key(const SDL_KeyboardEvent *key)
{
    printf("%s %s %d repeat %d window %u held %d\n",
           key->type == SDL_KEYDOWN ? "keydown" : "keyup",
           SDL_GetScancodeName(key->keysym.scancode), (int)key->keysym.sym,
           (int)key->repeat, (unsigned)key->windowID,
           (int)SDL_GetKeyboardState(NULL)[key->keysym.scancode]);
}

/* Print each keyboard event, and the text a game would read, until Escape
   comes up or the time is over. */
static void report_keys(void)
{
    Uint32 start = SDL_GetTicks();
    SDL_Event event;

    SDL_StartTextInput();
    printf("ready\n");
    while (SDL_GetTicks() - start < PATIENCE) {
        while (SDL_PollEvent(&event)) {
            if (event.type == SDL_TEXTINPUT) {
                printf("textinput %s\n", event.text.text);
            } else if (event.type == SDL_KEYDOWN || event.type == SDL_KEYUP) {
                print_key(&event.key);
                if (event.type == SDL_KEYUP &&
                    event.key.keysym.scancode == SDL_SCANCODE_ESCAPE) {
                    return;
                }
            }
        }
        SDL_Delay(5);
    }
    printf("time is over\n");
}

static void mode_keys(void)
{
    SDL_Window *window;

    start_video();
    window = open_window(480, 360, 0);
    printf("window %u\n", (unsigned)SDL_GetWindowID(window));
    report_keys();
    SDL_Quit();
}

static void mode_keys_without_window(void)
{
    start_video();
    report_keys();
    SDL_Quit();
}

/* Both buffers are filled, so the next frame makes the driver wait for a
   RELEASE, and read what the host has sent meanwhile. The test makes the file
   "go" in HOME once it has sent everything. */
static void mode_keys_after_waiting(void)
{
    SDL_Window *window;
    Uint32 start;
    char go[1024];
    int n;

    start_video();
    window = open_window(480, 360, 0);
    printf("window %u\n", (unsigned)SDL_GetWindowID(window));
    for (n = 0; n < 2; n++) {
        fill_all(surface_of(window), 255, 0, 0);
        present(window);
    }
    printf("full\n");
    snprintf(go, sizeof(go), "%s/go", getenv("HOME"));
    start = SDL_GetTicks();
    while (access(go, F_OK) != 0 && SDL_GetTicks() - start < PATIENCE) {
        SDL_Delay(5);
    }
    present(window);
    report_keys();
    SDL_Quit();
}

static void print_button(const SDL_MouseButtonEvent *button)
{
    printf("%s %d window %u held %d\n",
           button->type == SDL_MOUSEBUTTONDOWN ? "mousedown" : "mouseup",
           (int)button->button, (unsigned)button->windowID,
           (SDL_GetMouseState(NULL, NULL) & SDL_BUTTON(button->button)) != 0);
}

/* Print the events that are waiting, without taking any new ones. Returns
   whether one of them was SDL_QUIT. */
static SDL_bool print_input(void)
{
    SDL_bool quit = SDL_FALSE;
    SDL_Event event;

    while (SDL_PeepEvents(&event, 1, SDL_GETEVENT, SDL_FIRSTEVENT,
                          SDL_LASTEVENT) == 1) {
        switch (event.type) {
        case SDL_KEYDOWN:
        case SDL_KEYUP:
            print_key(&event.key);
            break;
        case SDL_TEXTINPUT:
            printf("textinput %s\n", event.text.text);
            break;
        case SDL_MOUSEMOTION:
            printf("motion %d %d window %u buttons %u\n", event.motion.xrel,
                   event.motion.yrel, (unsigned)event.motion.windowID,
                   (unsigned)event.motion.state);
            break;
        case SDL_MOUSEBUTTONDOWN:
        case SDL_MOUSEBUTTONUP:
            print_button(&event.button);
            break;
        case SDL_MOUSEWHEEL:
            printf("mousewheel\n");
            break;
        case SDL_QUIT:
            printf("quit\n");
            quit = SDL_TRUE;
            break;
        case SDL_WINDOWEVENT:
            if (event.window.event == SDL_WINDOWEVENT_HIDDEN ||
                event.window.event == SDL_WINDOWEVENT_SHOWN) {
                printf("%s window %u\n",
                       event.window.event == SDL_WINDOWEVENT_HIDDEN ? "hidden"
                                                                    : "shown",
                       (unsigned)event.window.windowID);
            }
            break;
        default:
            break;
        }
    }
    return quit;
}

static void draw(SDL_Window *window, Uint8 r, Uint8 g, Uint8 b)
{
    fill_all(surface_of(window), r, g, b);
    present(window);
}

/* As LBreakoutHD makes its window: of no size, and then fullscreen. */
static SDL_Window *fullscreen_window(void)
{
    SDL_Window *window = SDL_CreateWindow("sdlapp", 0, 0, 0, 0, 0);

    if (!window || SDL_SetWindowFullscreen(window, SDL_WINDOW_FULLSCREEN_DESKTOP) < 0) {
        fail("fullscreen window");
    }
    return window;
}

/* Draw five times, saying how long each took, so that the test can send
   something while the program is drawing. */
static void time_draws(SDL_Window *window)
{
    int n;

    for (n = 0; n < 5; n++) {
        Uint32 start;

        fill_all(surface_of(window), 0, 0, (Uint8)n);
        start = SDL_GetTicks();
        printf("drawing\n");
        present(window);
        printf("took %u\n", (unsigned)(SDL_GetTicks() - start));
        SDL_PumpEvents();
        print_input();
    }
}

static void set_relative(SDL_bool on)
{
    int result = SDL_SetRelativeMouseMode(on);

    printf("relative %d mode %d\n", result, (int)SDL_GetRelativeMouseMode());
}

/* As LBreakoutHD takes and gives back the mouse, in View::grabInput. */
static void grab_input(SDL_Window *window, SDL_bool grab)
{
    SDL_SetWindowGrab(window, grab);
    SDL_ShowCursor(grab ? 0 : 1);
    SDL_SetHintWithPriority(SDL_HINT_MOUSE_RELATIVE_MODE_WARP,
                            grab ? "1" : "0", SDL_HINT_OVERRIDE);
    set_relative(grab);
    if (grab) {
        SDL_GetRelativeMouseState(NULL, NULL);
    }
}

static SDL_Window *announced_window(int w, int h)
{
    SDL_Window *window = open_window(w, h, 0);

    printf("window %u\n", (unsigned)SDL_GetWindowID(window));
    return window;
}

/* The test makes the files sign-0, sign-1, ... in HOME, each with a command.
   For each, the program takes what the host has sent, prints it, and then does
   the command. It takes no events at any other time, so all that was sent
   before a sign was made arrives together. */
static void obey_signs(SDL_Window *window)
{
    int n;

    SDL_StartTextInput();
    printf("ready\n");
    for (n = 0;; n++) {
        char path[1024], command[64];
        Uint32 start = SDL_GetTicks();
        FILE *sign;
        int x, y;

        snprintf(path, sizeof(path), "%s/sign-%d", getenv("HOME"), n);
        while (!(sign = fopen(path, "r"))) {
            if (SDL_GetTicks() - start >= PATIENCE) {
                printf("time is over\n");
                return;
            }
            SDL_Delay(5);
        }
        if (!fgets(command, sizeof(command), sign)) {
            command[0] = '\0';
        }
        fclose(sign);
        command[strcspn(command, "\n")] = '\0';

        SDL_PumpEvents();
        print_input();

        if (strcmp(command, "relative on") == 0) {
            set_relative(SDL_TRUE);
        } else if (strcmp(command, "relative off") == 0) {
            set_relative(SDL_FALSE);
        } else if (strcmp(command, "game on") == 0) {
            grab_input(window, SDL_TRUE);
        } else if (strcmp(command, "game off") == 0) {
            grab_input(window, SDL_FALSE);
        } else if (strcmp(command, "state") == 0) {
            Uint32 buttons = SDL_GetRelativeMouseState(&x, &y);

            printf("state moved %d %d buttons %u focus %d\n", x, y,
                   (unsigned)buttons,
                   window != NULL && SDL_GetMouseFocus() == window);
        } else if (strcmp(command, "hide cursor") == 0) {
            SDL_ShowCursor(0);
        } else if (strcmp(command, "destroy window") == 0) {
            SDL_DestroyWindow(window);
            window = NULL;
        } else if (strcmp(command, "small window") == 0) {
            window = announced_window(200, 100);
        } else if (strcmp(command, "change environment") == 0) {
            SDL_setenv("MOGRIX_WHEEL_PIXELS", "99", 1);
        } else if (strcmp(command, "draw red") == 0) {
            draw(window, 255, 0, 0);
        } else if (strcmp(command, "draw green") == 0) {
            draw(window, 0, 255, 0);
        } else if (strcmp(command, "draw blue") == 0) {
            draw(window, 0, 0, 255);
        } else if (strcmp(command, "time draws") == 0) {
            time_draws(window);
        } else if (strcmp(command, "fullscreen window") == 0) {
            SDL_DestroyWindow(window);
            window = fullscreen_window();
        } else if (strcmp(command, "size") == 0) {
            SDL_GetWindowSize(window, &x, &y);
            printf("size %dx%d surface %dx%d\n", x, y, surface_of(window)->w,
                   surface_of(window)->h);
        } else if (strcmp(command, "pumps") == 0) {
            for (x = 0; x < 50; x++) {
                SDL_PumpEvents();
                print_input();
            }
        } else if (strcmp(command, "await quit") == 0) {
            start = SDL_GetTicks();
            do {
                SDL_Delay(5);
                SDL_PumpEvents();
            } while (!print_input() && SDL_GetTicks() - start < PATIENCE);
        } else if (strcmp(command, "end") == 0) {
            printf("did %d\n", n);
            return;
        } else if (strcmp(command, "nothing") != 0) {
            printf("error: no such command: %s\n", command);
            exit(1);
        }
        printf("did %d\n", n);
    }
}

static void mode_mouse(void)
{
    start_video();
    obey_signs(announced_window(480, 360));
    SDL_Quit();
}

static void mode_mouse_without_window(void)
{
    start_video();
    obey_signs(NULL);
    SDL_Quit();
}

/* Report events until SDL_QUIT or until the time is over, and draw all the
   time if told to. */
static void report_until_quit(SDL_Window *window, SDL_bool redraw)
{
    Uint32 start = SDL_GetTicks();
    int n = 0;

    printf("ready\n");
    while (SDL_GetTicks() - start < 2 * PATIENCE) {
        SDL_PumpEvents();
        if (print_input()) {
            return;
        }
        if (redraw) {
            n++;
            draw(window, (Uint8)n, (Uint8)(n >> 8), 77);
            printf("drew %d\n", n);
        }
        SDL_Delay(10);
    }
    printf("time is over\n");
}

static void mode_wait(void)
{
    SDL_Window *window;

    start_video();
    window = announced_window(480, 360);
    draw(window, 255, 0, 0);
    report_until_quit(window, SDL_FALSE);
    SDL_Quit();
}

static void mode_redraw(void)
{
    start_video();
    report_until_quit(announced_window(480, 360), SDL_TRUE);
    SDL_Quit();
}

/* What the host sends before the file "go" is made in HOME is read by the
   drawing, and not handled before the video system is quit and started
   again. */
static void mode_reinit_unhandled(void)
{
    SDL_Window *window;
    Uint32 start;
    char go[1024];

    start_video();
    window = announced_window(480, 360);
    printf("ready\n");
    snprintf(go, sizeof(go), "%s/go", getenv("HOME"));
    start = SDL_GetTicks();
    while (access(go, F_OK) != 0 && SDL_GetTicks() - start < PATIENCE) {
        SDL_Delay(5);
    }
    draw(window, 255, 0, 0);
    SDL_Quit();

    start_video();
    report_until_quit(announced_window(480, 360), SDL_FALSE);
    SDL_Quit();
}

/* Waiting. The test compares these times with its own clock. */
static double monotonic(void)
{
    struct timespec now;

    clock_gettime(CLOCK_MONOTONIC, &now);
    return now.tv_sec + now.tv_nsec / 1e9;
}

/* A window with a picture, and no event left over from making it. */
static SDL_Window *settled_window(void)
{
    SDL_Window *window = announced_window(480, 360);
    SDL_Event event;

    draw(window, 255, 0, 0);
    while (SDL_PollEvent(&event)) {
    }
    return window;
}

static void next_event(SDL_Event *event, int timeout)
{
    int got = timeout < 0 ? SDL_WaitEvent(event)
                          : SDL_WaitEventTimeout(event, timeout);

    if (!got) {
        fail("the wait gave no event");
    }
}

static void report_time(const char *what)
{
    printf("got %s %.6f\n", what, monotonic());
}

/* Wait for events and say when each that the tests send has come, until there
   have been two SDL_QUIT or the program is killed. */
static void report_events(int timeout)
{
    int quits = 0;
    SDL_Event event;

    printf("ready\n");
    while (quits < 2) {
        next_event(&event, timeout);
        if (event.type == SDL_KEYDOWN) {
            report_time(SDL_GetScancodeName(event.key.keysym.scancode));
        } else if (event.type == SDL_WINDOWEVENT &&
                   event.window.event == SDL_WINDOWEVENT_HIDDEN) {
            report_time("hidden");
        } else if (event.type == SDL_QUIT) {
            report_time("quit");
            quits++;
        }
    }
}

static void mode_wait_event(void)
{
    start_video();
    settled_window();
    report_events(-1);
    SDL_Quit();
}

static void mode_wait_long(void)
{
    start_video();
    settled_window();
    report_events(60000);
    SDL_Quit();
}

/* As LBreakoutHD, which looks for joysticks. */
static void mode_wait_joystick(void)
{
    start_video();
    if (SDL_InitSubSystem(SDL_INIT_JOYSTICK) < 0) {
        fail("SDL_INIT_JOYSTICK");
    }
    printf("joysticks %d\n", SDL_NumJoysticks());
    settled_window();
    report_events(-1);
    SDL_Quit();
}

static void mode_wait_short(void)
{
    SDL_Event event;
    int n;

    start_video();
    settled_window();
    for (n = 0; n < 10; n++) {
        double start = monotonic();
        int got = SDL_WaitEventTimeout(&event, 100);

        printf("waited %d %.3f\n", got, (monotonic() - start) * 1000);
    }
    SDL_Quit();
}

/* The other thread or the timer: it pushes an event that says when. */
static double pushed_at;

static void push_user_event(void)
{
    SDL_Event event;

    SDL_zero(event);
    event.type = SDL_USEREVENT;
    pushed_at = monotonic();
    if (SDL_PushEvent(&event) != 1) {
        fail("SDL_PushEvent");
    }
}

static void await_user_event(void)
{
    SDL_Event event;

    do {
        next_event(&event, -1);
    } while (event.type != SDL_USEREVENT);
}

static int pushing_thread(void *unused)
{
    int n;

    (void)unused;
    for (n = 0; n < 5; n++) {
        SDL_Delay(100);
        push_user_event();
    }
    return 0;
}

static void report_pushed(void)
{
    int n;

    for (n = 0; n < 5; n++) {
        await_user_event();
        printf("latency %.3f\n", (monotonic() - pushed_at) * 1000);
    }
}

#define RACES 3000

static SDL_sem *taken;

/* Push as soon as the last event has been taken, a little later each time, so
   that some pushes come just as the program goes to sleep. */
static int racing_thread(void *unused)
{
    int n;

    (void)unused;
    for (n = 0; n < RACES; n++) {
        const Uint64 end = SDL_GetPerformanceCounter() +
                           SDL_GetPerformanceFrequency() / 1000000 * (n % 60);

        while (SDL_GetPerformanceCounter() < end) {
        }
        push_user_event();
        if (SDL_SemWaitTimeout(taken, 1000) != 0) {
            printf("error: event %d was slept on\n", n);
            _exit(1);
        }
    }
    return 0;
}

static void race(void)
{
    SDL_Thread *thread;
    int n;

    taken = SDL_CreateSemaphore(0);
    thread = SDL_CreateThread(racing_thread, "racing", NULL);
    if (!taken || !thread) {
        fail("racing thread");
    }
    for (n = 0; n < RACES; n++) {
        await_user_event();
        SDL_SemPost(taken);
    }
    SDL_WaitThread(thread, NULL);
    printf("raced %d\n", n);
}

static void mode_wait_thread(void)
{
    SDL_Thread *thread;

    start_video();
    settled_window();
    thread = SDL_CreateThread(pushing_thread, "pushing", NULL);
    if (!thread) {
        fail("SDL_CreateThread");
    }
    report_pushed();
    SDL_WaitThread(thread, NULL);
    race();
    report_events(-1);
    SDL_Quit();
}

static Uint32 pushing_timer(Uint32 interval, void *left)
{
    push_user_event();
    return --*(int *)left ? interval : 0;
}

static void mode_wait_timer(void)
{
    static int left = 5;

    start_video();
    if (SDL_InitSubSystem(SDL_INIT_TIMER) < 0) {
        fail("SDL_INIT_TIMER");
    }
    settled_window();
    if (!SDL_AddTimer(100, pushing_timer, &left)) {
        fail("SDL_AddTimer");
    }
    report_pushed();
    report_events(-1);
    SDL_Quit();
}

/* The video system is quit and started again before the thread pushes. */
static void mode_wait_reinit(void)
{
    start_video();
    settled_window();
    SDL_Quit();
    mode_wait_thread();
}

/* Returns once the test has made the file "go" in HOME, taking no events. */
static void await_go(void)
{
    Uint32 start = SDL_GetTicks();
    char go[1024];

    snprintf(go, sizeof(go), "%s/go", getenv("HOME"));
    while (access(go, F_OK) != 0 && SDL_GetTicks() - start < PATIENCE) {
        SDL_Delay(5);
    }
}

static void report_wait_for(Uint32 type)
{
    double start = monotonic();
    SDL_Event event;

    do {
        next_event(&event, -1);
    } while (event.type != type);
    printf("waited %.3f\n", (monotonic() - start) * 1000);
}

/* Draws after the host has sent a key, which the drawing reads, and then
   waits. */
static void mode_wait_drawn(void)
{
    SDL_Window *window;

    start_video();
    window = settled_window();
    printf("ready\n");
    await_go();
    draw(window, 0, 255, 0);
    report_wait_for(SDL_KEYDOWN);
    SDL_Quit();
}

/* As wait-drawn, for two Selects and a click of the wheel, by a program that
   does not want button events. The driver leaves the second up, and the wheel
   after it, for a later look, though nothing more will come from the host. */
static void mode_wait_left(void)
{
    SDL_Window *window;

    start_video();
    window = settled_window();
    set_relative(SDL_TRUE);
    SDL_EventState(SDL_MOUSEBUTTONDOWN, SDL_IGNORE);
    SDL_EventState(SDL_MOUSEBUTTONUP, SDL_IGNORE);
    printf("ready\n");
    await_go();
    draw(window, 0, 255, 0);
    report_wait_for(SDL_MOUSEMOTION);
    SDL_Quit();
}

/* Three pictures and then only waiting. The third has no buffer. */
static void mode_wait_pending(void)
{
    SDL_Window *window;

    start_video();
    window = settled_window();
    draw(window, 0, 255, 0);
    draw(window, 0, 0, 255);
    report_events(-1);
    SDL_Quit();
}

static const struct
{
    const char *name;
    void (*run)(void);
} modes[] = {
    { "display", mode_display },
    { "corners", mode_corners },
    { "small", mode_small },
    { "large", mode_large },
    { "shrink", mode_shrink },
    { "renderer", mode_renderer },
    { "animate", mode_animate },
    { "partial", mode_partial },
    { "stops", mode_stops },
    { "reinit", mode_reinit },
    { "hostgone", mode_hostgone },
    { "keys", mode_keys },
    { "keys-without-window", mode_keys_without_window },
    { "keys-after-waiting", mode_keys_after_waiting },
    { "mouse", mode_mouse },
    { "mouse-without-window", mode_mouse_without_window },
    { "wait", mode_wait },
    { "redraw", mode_redraw },
    { "reinit-unhandled", mode_reinit_unhandled },
    { "wait-event", mode_wait_event },
    { "wait-long", mode_wait_long },
    { "wait-joystick", mode_wait_joystick },
    { "wait-short", mode_wait_short },
    { "wait-thread", mode_wait_thread },
    { "wait-timer", mode_wait_timer },
    { "wait-reinit", mode_wait_reinit },
    { "wait-drawn", mode_wait_drawn },
    { "wait-left", mode_wait_left },
    { "wait-pending", mode_wait_pending },
};

int main(int argc, char **argv)
{
    size_t i;

    setvbuf(stdout, NULL, _IOLBF, 0);
    for (i = 0; argc > 1 && i < sizeof(modes) / sizeof(modes[0]); i++) {
        if (strcmp(argv[1], modes[i].name) == 0) {
            modes[i].run();
            return 0;
        }
    }
    printf("error: no such mode\n");
    return 2;
}
