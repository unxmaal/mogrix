/*
 * sdlfe.c: an SDL2 front end for Simon Tatham's Puzzles, many games in one
 * program, for a 480x360 screen with a wheel, Select and Back.
 * MIT licence, as the puzzles (see LICENCE).
 *
 * The wheel arrives as the arrow keys Up and Down, Select as Return and Back
 * as Escape. Fonts are in MOGRIX_APP_DIR/share/puzzles, and HOME holds one
 * saved game for each puzzle and the name of the one last played.
 * PUZZLES_SEED, if set, is the seed of the random numbers, for tests.
 */
#include <errno.h>
#include <math.h>
#include <time.h>
#include <stdarg.h>
#include <stdint.h>
#include <unistd.h>
#include <SDL.h>
#include <SDL_ttf.h>
#include "puzzles.h"

#define SCREEN_W 480
#define SCREEN_H 360
#define BAR_H 24
#define HOLD_MS 600
#define MIN_TILE 20		/* presets with smaller cells are not offered */

static const struct app_game { const game *g; const char *file; } games[] = {
    { &net, "net" }, { &mines, "mines" }, { &pattern, "pattern" },
    { &flood, "flood" }, { &lightup, "lightup" }, { &untangle, "untangle" },
    { &samegame, "samegame" },
};
#define NGAMES ((int)lenof(games))

struct frontend {
    SDL_Window *window;
    SDL_Surface *canvas;	/* the whole screen */
    uint32_t *px;
    SDL_Rect clip;
    int ox, oy;			/* where the puzzle starts */
    SDL_Rect puzzle;		/* all that it may draw on */
    midend *me;
    int game;			/* index into games, or -1 */
    bool ready;			/* it has a puzzle, which can be saved */
    float *colours;
    int ncolours;
    char status[256];
    bool bar, timer, dirty, hidden, dragging;
    Uint32 last_tick;
    bool select_down, select_turned, hold_shown;
    Uint32 select_at;
};
static frontend fe[1];
static const char *home, *appdir;

static void fail(const char *what)
{
    fprintf(stderr, "puzzles: %s: %s\n", what, SDL_GetError());
    exit(1);
}

/* ---- what the puzzles require of a platform ---- */

void fatal(const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    fprintf(stderr, "puzzles: fatal: ");
    vfprintf(stderr, fmt, ap);
    fprintf(stderr, "\n");
    va_end(ap);
    exit(1);
}

void get_random_seed(void **randseed, int *randseedsize)
{
    const char *fixed = getenv("PUZZLES_SEED");
    Uint64 *seed = snew(Uint64);
    *seed = fixed ? strtoull(fixed, NULL, 10) :
        SDL_GetPerformanceCounter() ^ ((Uint64)time(NULL) << 32);
    *randseed = seed;
    *randseedsize = sizeof(*seed);
}

void frontend_default_colour(frontend *f, float *out)
{
    out[0] = out[1] = out[2] = 0.9F;
}

void activate_timer(frontend *f)
{
    if (!f->timer) {
        f->timer = true;
        f->last_tick = SDL_GetTicks();
    }
}

void deactivate_timer(frontend *f) { f->timer = false; }

/* ---- pixels ---- */

static uint32_t rgb(int colour)
{
    const float *c = fe->colours + 3 * colour;
    return 0xff000000u | (uint32_t)(c[0] * 255 + .5F) << 16 |
        (uint32_t)(c[1] * 255 + .5F) << 8 | (uint32_t)(c[2] * 255 + .5F);
}

/* Screen coordinates, clipped; `a` is coverage from 0 to 1. */
static void blend(int x, int y, uint32_t c, float a)
{
    uint32_t *p, d;
    int k, r, g, b;
    if (a <= 0 || x < fe->clip.x || y < fe->clip.y ||
        x >= fe->clip.x + fe->clip.w || y >= fe->clip.y + fe->clip.h)
        return;
    p = fe->px + y * SCREEN_W + x;
    if (a >= 1) {
        *p = c;
        return;
    }
    d = *p;
    k = (int)(a * 256);
    r = ((c >> 16 & 255) * k + (d >> 16 & 255) * (256 - k)) >> 8;
    g = ((c >> 8 & 255) * k + (d >> 8 & 255) * (256 - k)) >> 8;
    b = ((c & 255) * k + (d & 255) * (256 - k)) >> 8;
    *p = 0xff000000u | r << 16 | g << 8 | b;
}

static void box(int x, int y, int w, int h, uint32_t colour)
{
    int i, j;
    for (j = y; j < y + h; j++)
        for (i = x; i < x + w; i++)
            blend(i, j, colour, 1);
}

/* A line with round ends, between pixel centres. */
static void capsule(float x1, float y1, float x2, float y2, float width,
                    uint32_t c)
{
    float dx = x2 - x1, dy = y2 - y1, len2 = dx * dx + dy * dy, half;
    int x, y, xa, xb, ya, yb;
    half = width / 2;
    xa = (int)floorf(fminf(x1, x2) - half - 1);
    xb = (int)ceilf(fmaxf(x1, x2) + half + 1);
    ya = (int)floorf(fminf(y1, y2) - half - 1);
    yb = (int)ceilf(fmaxf(y1, y2) + half + 1);
    xa = max(xa, fe->clip.x);
    ya = max(ya, fe->clip.y);
    xb = min(xb, fe->clip.x + fe->clip.w - 1);
    yb = min(yb, fe->clip.y + fe->clip.h - 1);
    for (y = ya; y <= yb; y++)
        for (x = xa; x <= xb; x++) {
            float t = len2 > 0 ? ((x - x1) * dx + (y - y1) * dy) / len2 : 0;
            float ex, ey;
            t = t < 0 ? 0 : t > 1 ? 1 : t;
            ex = x - x1 - t * dx;
            ey = y - y1 - t * dy;
            blend(x, y, c, half + 0.5F - sqrtf(ex * ex + ey * ey));
        }
}

/* ---- the drawing API ---- */

static struct { TTF_Font *font; int size, type; } fonts[32];
static int nfonts;

static TTF_Font *font(int type, int size)
{
    char path[1024];
    int i;
    if (size < 6)
        size = 6;
    for (i = 0; i < nfonts; i++)
        if (fonts[i].size == size && fonts[i].type == type)
            return fonts[i].font;
    if (nfonts == (int)lenof(fonts)) {
        for (i = 0; i < nfonts; i++)
            TTF_CloseFont(fonts[i].font);
        nfonts = 0;
    }
    snprintf(path, sizeof(path), "%s/share/puzzles/%s", appdir,
             type == FONT_FIXED ? "DejaVuSansMono-Bold.ttf"
             : "DejaVuSans-Bold.ttf");
    fonts[nfonts].font = TTF_OpenFont(path, size);
    if (!fonts[nfonts].font)
        fail(path);
    fonts[nfonts].size = size;
    fonts[nfonts].type = type;
    return fonts[nfonts++].font;
}

/* Screen coordinates; `align` as in puzzles.h. */
static void text_at(int x, int y, int type, int size, int align,
                    uint32_t ink, const char *s)
{
    TTF_Font *f;
    SDL_Surface *t;
    SDL_Color colour = { ink >> 16, ink >> 8, ink, 255 };
    SDL_Rect r;
    if (!*s)
        return;
    f = font(type, size);
    t = TTF_RenderUTF8_Blended(f, s, colour);
    if (!t)
        fail("TTF_RenderUTF8_Blended");
    r.x = x - (align & ALIGN_HCENTRE ? t->w / 2 :
               align & ALIGN_HRIGHT ? t->w : 0);
    r.y = y - (align & ALIGN_VCENTRE ? t->h / 2 : TTF_FontAscent(f));
    r.w = t->w;
    r.h = t->h;
    SDL_SetClipRect(fe->canvas, &fe->clip);
    SDL_BlitSurface(t, NULL, fe->canvas, &r);
    SDL_SetClipRect(fe->canvas, NULL);
    SDL_FreeSurface(t);
}

static void d_text(drawing *dr, int x, int y, int type, int size, int align,
                   int colour, const char *s)
{
    text_at(x + fe->ox, y + fe->oy, type, size, align, rgb(colour), s);
}

static void d_rect(drawing *dr, int x, int y, int w, int h, int colour)
{
    box(x + fe->ox, y + fe->oy, w, h, rgb(colour));
}

static void d_line(drawing *dr, int x1, int y1, int x2, int y2, int colour)
{
    capsule(x1 + fe->ox, y1 + fe->oy, x2 + fe->ox, y2 + fe->oy, 1.0F,
            rgb(colour));
}

static void d_thick_line(drawing *dr, float thickness, float x1, float y1,
                         float x2, float y2, int colour)
{
    /* As gtk.c: these coordinates are pixel corners, not centres. */
    capsule(x1 + fe->ox - .5F, y1 + fe->oy - .5F, x2 + fe->ox - .5F,
            y2 + fe->oy - .5F, thickness < 1 ? 1 : thickness, rgb(colour));
}

static int compare_floats(const void *a, const void *b)
{
    float x = *(const float *)a, y = *(const float *)b;
    return x < y ? -1 : x > y;
}

static void d_polygon(drawing *dr, const int *p, int n, int fill, int outline)
{
    int i, x, y, lo, hi;
    if (fill >= 0) {
        float *cut = snewn(n, float);
        lo = hi = p[1];
        for (i = 1; i < n; i++) {
            lo = min(lo, p[2 * i + 1]);
            hi = max(hi, p[2 * i + 1]);
        }
        for (y = lo; y <= hi; y++) {
            int m = 0, j;
            for (i = 0; i < n; i++) {
                int ax = p[2 * i], ay = p[2 * i + 1];
                int bx = p[2 * ((i + 1) % n)], by = p[2 * ((i + 1) % n) + 1];
                if ((ay <= y && by > y) || (by <= y && ay > y))
                    cut[m++] = ax + (float)(y - ay) * (bx - ax) / (by - ay);
            }
            qsort(cut, m, sizeof(*cut), compare_floats);
            for (j = 0; j + 1 < m; j += 2)
                for (x = (int)ceilf(cut[j]); x <= (int)floorf(cut[j + 1]); x++)
                    blend(x + fe->ox, y + fe->oy, rgb(fill), 1);
        }
        sfree(cut);
    }
    for (i = 0; i < n; i++)
        d_line(dr, p[2 * i], p[2 * i + 1], p[2 * ((i + 1) % n)],
               p[2 * ((i + 1) % n) + 1], outline);
}

static void d_circle(drawing *dr, int cx, int cy, int radius, int fill,
                     int outline)
{
    int x, y;
    for (y = -radius - 1; y <= radius + 1; y++)
        for (x = -radius - 1; x <= radius + 1; x++) {
            float d = sqrtf((float)(x * x + y * y));
            if (fill >= 0)
                blend(cx + x + fe->ox, cy + y + fe->oy, rgb(fill),
                      radius - d + .5F);
            blend(cx + x + fe->ox, cy + y + fe->oy, rgb(outline),
                  1 - fabsf(d - radius));
        }
}

static void d_update(drawing *dr, int x, int y, int w, int h) {}

static void unclip_all(void)
{
    fe->clip.x = fe->clip.y = 0;
    fe->clip.w = SCREEN_W;
    fe->clip.h = SCREEN_H;
}

static void d_clip(drawing *dr, int x, int y, int w, int h)
{
    SDL_Rect r = { x + fe->ox, y + fe->oy, w, h };
    if (!SDL_IntersectRect(&r, &fe->puzzle, &fe->clip))
        fe->clip.w = fe->clip.h = 0;
}

static void d_unclip(drawing *dr) { fe->clip = fe->puzzle; }
static void d_start(drawing *dr) { fe->clip = fe->puzzle; }
static void d_end(drawing *dr) { fe->dirty = true; }

static void d_status(drawing *dr, const char *s)
{
    snprintf(fe->status, sizeof(fe->status), "%s", s);
    fe->dirty = true;
}

struct blitter { int w, h; uint32_t *px; };

static blitter *d_blitter_new(drawing *dr, int w, int h)
{
    blitter *bl = snew(blitter);
    bl->w = w;
    bl->h = h;
    bl->px = snewn(w * h, uint32_t);
    memset(bl->px, 0, w * h * sizeof(uint32_t));
    return bl;
}

static void d_blitter_free(drawing *dr, blitter *bl)
{
    sfree(bl->px);
    sfree(bl);
}

static void blit_copy(blitter *bl, int x, int y, bool save)
{
    int i, j;
    for (j = 0; j < bl->h; j++)
        for (i = 0; i < bl->w; i++) {
            int sx = x + i + fe->ox, sy = y + j + fe->oy;
            if (sx < 0 || sy < 0 || sx >= SCREEN_W || sy >= SCREEN_H)
                continue;
            if (save)
                bl->px[j * bl->w + i] = fe->px[sy * SCREEN_W + sx];
            else
                fe->px[sy * SCREEN_W + sx] = bl->px[j * bl->w + i];
        }
}

static void d_blitter_save(drawing *dr, blitter *bl, int x, int y)
{
    blit_copy(bl, x, y, true);
}

static void d_blitter_load(drawing *dr, blitter *bl, int x, int y)
{
    blit_copy(bl, x, y, false);
}

static char *d_fallback(drawing *dr, const char *const *strings, int n)
{
    return dupstr(strings[0]);
}

static const struct drawing_api sdl_drawing = {
    1, d_text, d_rect, d_line, d_polygon, d_circle, d_update, d_clip, d_unclip,
    d_start, d_end, d_status, d_blitter_new, d_blitter_free, d_blitter_save,
    d_blitter_load,
    NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
    d_fallback, d_thick_line,
};

/* ---- files, all of them in HOME ---- */

static void home_path(char *buf, size_t size, const char *name,
                      const char *suffix)
{
    snprintf(buf, size, "%s/%s%s", home, name, suffix);
}

static void write_file(void *ctx, const void *buf, int len)
{
    if (fwrite(buf, 1, len, ctx) != (size_t)len)
        perror("puzzles: write");
}

static bool read_file(void *ctx, void *buf, int len)
{
    return fread(buf, 1, len, ctx) == (size_t)len;
}

static void replace_file(const char *name, const char *suffix, bool serialise,
                         const char *text)
{
    char path[1024], tmp[1040];
    FILE *f;
    home_path(path, sizeof(path), name, suffix);
    snprintf(tmp, sizeof(tmp), "%s.tmp", path);
    f = fopen(tmp, "wb");
    if (!f) {
        perror(tmp);
        return;
    }
    if (serialise)
        midend_serialise(fe->me, write_file, f);
    else
        write_file(f, text, strlen(text));
    if (fflush(f) || ferror(f) || fsync(fileno(f))) {
        perror(tmp);
        fclose(f);
    } else if (fclose(f) || rename(tmp, path))
        perror(path);
    else
        return;
    unlink(tmp);
}

static void save(void)
{
    if (fe->game < 0 || !fe->ready)
        return;
    replace_file(games[fe->game].file, ".sav", true, NULL);
    replace_file("current", "", false, games[fe->game].file);
}

static void quit(void)
{
    int i;
    save();
    if (fe->me)
        midend_free(fe->me);
    for (i = 0; i < nfonts; i++)
        TTF_CloseFont(fonts[i].font);
    sfree(fe->colours);
    SDL_FreeSurface(fe->canvas);
    TTF_Quit();
    SDL_Quit();
    sfree(fe->px);
    exit(0);
}

/* ---- the screen ---- */

static void present(void)
{
    SDL_Surface *screen;
    if (fe->hidden)
        return;
    screen = SDL_GetWindowSurface(fe->window);
    if (!screen || SDL_BlitSurface(fe->canvas, NULL, screen, NULL) < 0 ||
        SDL_UpdateWindowSurface(fe->window) < 0)
        fail("cannot show a picture");
}

/* The status bar, and the mark that says Select has been held long enough. */
static void draw_extras(void)
{
    unclip_all();
    if (fe->bar) {
        box(0, SCREEN_H - BAR_H, SCREEN_W, BAR_H, 0xff202040);
        text_at(8, SCREEN_H - BAR_H / 2, FONT_VARIABLE, 17, ALIGN_VCENTRE,
                0xffffffff, fe->status);
    }
}

static void show_game(void)
{
    draw_extras();
    if (fe->hold_shown) {
        uint32_t keep[10][40];
        int j;
        for (j = 0; j < 10; j++)
            memcpy(keep[j], fe->px + j * SCREEN_W + SCREEN_W - 40, 160);
        box(SCREEN_W - 40, 0, 40, 10, 0xffff8000);
        present();
        for (j = 0; j < 10; j++)
            memcpy(fe->px + j * SCREEN_W + SCREEN_W - 40, keep[j], 160);
    } else
        present();
    fe->dirty = false;
}

static void full_redraw(void)
{
    unclip_all();
    box(0, 0, SCREEN_W, SCREEN_H, rgb(0));
    midend_force_redraw(fe->me);
    fe->dirty = true;
}

static void fit(void)
{
    int w = SCREEN_W, h;
    fe->ready = true;
    fe->bar = midend_wants_statusbar(fe->me);
    h = SCREEN_H - (fe->bar ? BAR_H : 0);
    midend_size(fe->me, &w, &h, true, 1.0);
    fe->ox = (SCREEN_W - w) / 2;
    fe->oy = (SCREEN_H - (fe->bar ? BAR_H : 0) - h) / 2;
    fe->puzzle.x = fe->ox;
    fe->puzzle.y = fe->oy;
    fe->puzzle.w = w;
    fe->puzzle.h = h;
    fprintf(stderr, "puzzles: %s %dx%d tile %d\n", games[fe->game].file, w, h,
            midend_tilesize(fe->me));
    fe->dragging = false;
    full_redraw();
}

static void message(const char *s)
{
    unclip_all();
    box(60, 150, 360, 60, 0xffffffff);
    box(63, 153, 354, 54, 0xff202040);
    text_at(SCREEN_W / 2, 180, FONT_VARIABLE, 24,
            ALIGN_HCENTRE | ALIGN_VCENTRE, 0xffffffff, s);
    present();
}

static void new_game(void)
{
    Uint32 start = SDL_GetTicks();
    message("New puzzle...");
    midend_new_game(fe->me);
    fprintf(stderr, "puzzles: generated in %u ms\n", SDL_GetTicks() - start);
    fit();
}

/* ---- input ---- */

enum { IN_NONE, IN_TURN, IN_SELECT, IN_HOLD, IN_BACK };
struct input { int what, turn; bool held; };

static void hide_wait(void)
{
    SDL_Event e;
    fe->hidden = true;
    fe->select_down = fe->hold_shown = false;
    save();
    while (fe->hidden) {
        if (!SDL_WaitEvent(&e))
            fail("SDL_WaitEvent");
        if (e.type == SDL_QUIT)
            quit();
        if (e.type == SDL_WINDOWEVENT &&
            e.window.event == SDL_WINDOWEVENT_SHOWN)
            fe->hidden = false;
    }
    fe->last_tick = SDL_GetTicks();
}

/* One event, as an input of ours. Returns false if there was none in time. */
static bool next_input(struct input *in, int timeout)
{
    SDL_Event e, peek;
    in->what = IN_NONE;
    if (!SDL_WaitEventTimeout(&e, timeout))
        return false;
    if (e.type == SDL_QUIT)
        quit();
    if (e.type == SDL_WINDOWEVENT) {
        if (e.window.event == SDL_WINDOWEVENT_HIDDEN) {
            hide_wait();
            fe->dirty = true;
        } else if (e.window.event == SDL_WINDOWEVENT_EXPOSED)
            fe->dirty = true;
    } else if (e.type == SDL_KEYDOWN && !e.key.repeat) {
        switch (e.key.keysym.scancode) {
          case SDL_SCANCODE_UP:
          case SDL_SCANCODE_DOWN:
            in->what = IN_TURN;
            in->turn = e.key.keysym.scancode == SDL_SCANCODE_DOWN ? 1 : -1;
            in->held = fe->select_down;
            if (fe->select_down)
                fe->select_turned = true;
            if (fe->hold_shown) {
                fe->hold_shown = false;
                fe->dirty = true;
            }
            break;
          case SDL_SCANCODE_RETURN:
            fe->select_down = true;
            fe->select_turned = false;
            fe->select_at = SDL_GetTicks();
            break;
          case SDL_SCANCODE_ESCAPE:
            in->what = IN_BACK;
            fe->select_down = fe->hold_shown = false;
            break;
          default:
            break;
        }
    } else if (e.type == SDL_KEYUP &&
               e.key.keysym.scancode == SDL_SCANCODE_RETURN &&
               fe->select_down) {
        fe->select_down = false;
        if (fe->hold_shown) {
            fe->hold_shown = false;
            fe->dirty = true;
        }
        /* The driver lets Select go before it says we are hidden. */
        if (SDL_PeepEvents(&peek, 1, SDL_PEEKEVENT, SDL_WINDOWEVENT,
                           SDL_WINDOWEVENT) == 1 &&
            peek.window.event == SDL_WINDOWEVENT_HIDDEN)
            return true;
        if (!fe->select_turned)
            in->what = SDL_GetTicks() - fe->select_at >= HOLD_MS ?
                IN_HOLD : IN_SELECT;
    }
    return true;
}

/* Show a message for a while, still answering the player. */
static void notice(const char *text, int ms)
{
    struct input in;
    Uint32 end = SDL_GetTicks() + ms;
    int left;
    message(text);
    while ((left = (int)(end - SDL_GetTicks())) > 0) {
        next_input(&in, left);
        if (fe->dirty) {	/* it was hidden meanwhile */
            fe->dirty = false;
            message(text);
        }
    }
    /* A Select that went down on the notice is not a click in the game. */
    fe->select_down = fe->hold_shown = false;
}

/* False if there is a saved game but it cannot be used. */
static bool load_game(const char *path)
{
    const char *err;
    FILE *f = fopen(path, "rb");
    if (!f) {
        if (errno == ENOENT) {
            new_game();
            return true;
        }
        err = strerror(errno);
    } else {
        err = midend_deserialise(fe->me, read_file, f);
        fclose(f);
        if (!err) {
            fit();
            return true;
        }
    }
    fprintf(stderr, "puzzles: %s: %s\n", path, err);
    return false;
}

static void open_game(int which)
{
    char path[1024], bad[1040];
    int n;

    save();
    if (fe->me) {
        midend_free(fe->me);
        sfree(fe->colours);
    }
    fe->game = which;
    fe->ready = false;
    fe->timer = false;
    fe->status[0] = '\0';
    fe->me = midend_new(fe, games[which].g, &sdl_drawing, fe);
    fe->colours = midend_colours(fe->me, &n);

    home_path(path, sizeof(path), games[which].file, ".sav");
    if (!load_game(path)) {
        /* Keep the file for whoever wants to know what was wrong with it. */
        snprintf(bad, sizeof(bad), "%s.bad", path);
        if (rename(path, bad))
            perror(bad);
        notice("Saved game unreadable", 1500);
        new_game();
    }
    save();
}

/* ---- menus ---- */

/* The row picked, or -1 for Back. */
static int menu(const char *title, const char **items, int n, int at)
{
    struct input in;
    int top = 0, row, size, w, shown = 7;
    for (;;) {
        if (at < top)
            top = at;
        if (at >= top + shown)
            top = at - shown + 1;
        unclip_all();
        box(0, 0, SCREEN_W, SCREEN_H, 0xff1c1c34);
        text_at(SCREEN_W / 2, 24, FONT_VARIABLE, 26,
                ALIGN_HCENTRE | ALIGN_VCENTRE, 0xffffd060, title);
        for (row = 0; row < shown && top + row < n; row++) {
            int y = 70 + row * 42;
            if (top + row == at)
                box(30, y - 20, SCREEN_W - 60, 40, 0xffb4b4de);
            for (size = 23;; size--) {	/* long preset names must still fit */
                TTF_SizeUTF8(font(FONT_VARIABLE, size), items[top + row], &w,
                             NULL);
                if (w <= SCREEN_W - 70 || size <= 12)
                    break;
            }
            text_at(SCREEN_W / 2, y, FONT_VARIABLE, size,
                    ALIGN_HCENTRE | ALIGN_VCENTRE,
                    top + row == at ? 0xff000000 : 0xffffffff, items[top + row]);
        }
        if (top > 0)
            text_at(SCREEN_W - 16, 70, FONT_VARIABLE, 20,
                    ALIGN_HCENTRE | ALIGN_VCENTRE, 0xffffd060, "\342\226\262");
        if (top + shown < n)
            text_at(SCREEN_W - 16, 322, FONT_VARIABLE, 20,
                    ALIGN_HCENTRE | ALIGN_VCENTRE, 0xffffd060, "\342\226\274");
        present();
        do {
            next_input(&in, 1000);
            if (fe->dirty) {
                fe->dirty = false;
                present();
            }
        } while (in.what == IN_NONE);
        if (in.what == IN_TURN)
            at = (at + in.turn + n) % n;
        else if (in.what == IN_BACK)
            return -1;
        else
            return at;
    }
}

/* False if the player went back. */
static bool choose_game(void)
{
    const char *names[NGAMES];
    int i, pick;
    for (i = 0; i < NGAMES; i++)
        names[i] = games[i].g->name;
    pick = menu("Choose Puzzle", names, NGAMES, max(fe->game, 0));
    if (pick < 0)
        return false;
    if (pick != fe->game)
        open_game(pick);
    return true;
}

struct preset { const char *title; game_params *params; int id; };

/* The cell size these parameters would get here. */
static int tile_for(const game *g, const game_params *params)
{
    /* No game_ui: no compute_size reads it, and Mines' new_ui(NULL) crashes. */
    int ts, w, h;
    for (ts = 1; ts < 200; ts++) {
        g->compute_size(params, ts + 1, NULL, &w, &h);
        if (w > SCREEN_W || h > SCREEN_H - BAR_H)
            break;
    }
    return ts;
}

static int add_presets(const struct preset_menu *m, struct preset *out, int n,
                       int room)
{
    int i;
    for (i = 0; i < m->n_entries && n < room; i++) {
        const struct preset_menu_entry *e = &m->entries[i];
        if (e->params) {
            /* Mines' other grids do not suit a cursor that goes by rows. */
            if (games[fe->game].g == &mines &&
                (!strstr(e->title, "Squares") || strstr(e->title, "wrap")))
                continue;
            if (tile_for(games[fe->game].g, e->params) >= MIN_TILE) {
                out[n].title = e->title;
                out[n].id = e->id;
                out[n++].params = e->params;
            }
        } else
            n = add_presets(e->submenu, out, n, room);
    }
    return n;
}

static bool choose_size(void)
{
    struct preset p[24];
    const char *titles[24];
    int i, ids, pick, n, at = 0;
    n = add_presets(midend_get_presets(fe->me, &ids), p, 0, (int)lenof(p));
    for (i = 0; i < n; i++) {
        titles[i] = p[i].title;
        if (p[i].id == midend_which_preset(fe->me))
            at = i;
    }
    if (!n)
        return false;
    pick = menu("Size", titles, n, at);
    if (pick < 0)
        return false;
    midend_set_params(fe->me, p[pick].params);
    new_game();
    return true;
}

static void game_menu(void)
{
    static const char *items[] = {
        "Resume", "New Game", "Undo", "Restart", "Size", "Choose Puzzle",
        "Quit",
    };
    int pick = 0;
    save();
    for (;;) {
        pick = menu(games[fe->game].g->name, items, lenof(items), pick);
        switch (pick) {
          case 1: new_game(); break;
          case 2:
            midend_process_key(fe->me, 0, 0, UI_UNDO);
            fe->dragging = false;
            break;
          case 3:
            midend_restart_game(fe->me);
            fe->dragging = false;
            break;
          case 4: if (!choose_size()) continue; break;
          case 5: if (!choose_game()) continue; break;
          case 6: quit(); break;
        }
        break;
    }
    full_redraw();
    save();
}

/* ---- playing ---- */

static int press(int button)
{
    return midend_process_key(fe->me, 0, 0, button);
}

struct where { bool known; int x, y; };

static struct where cursor(void)
{
    struct where c = { false, 0, 0 };
    int w, h;
    c.known = midend_get_cursor_location(fe->me, &c.x, &c.y, &w, &h);
    return c;
}

/* Press a direction; true if the cursor is somewhere else afterwards. */
static bool step(int button)
{
    struct where a = cursor(), b;
    int result = press(button);
    b = cursor();
    if (!a.known || !b.known)	/* all we have is what the game says */
        return result == PKR_SOME_EFFECT;
    return a.x != b.x || a.y != b.y;
}

/* One click: along the row, and on to the next or previous row at its end. */
static void walk(int turn)
{
    int fwd = turn > 0 ? CURSOR_RIGHT : CURSOR_LEFT;
    int back = turn > 0 ? CURSOR_LEFT : CURSOR_RIGHT;
    int down = turn > 0 ? CURSOR_DOWN : CURSOR_UP;
    int up = turn > 0 ? CURSOR_UP : CURSOR_DOWN;
    struct where a = cursor(), b;
    int i;

    if (step(fwd)) {
        b = cursor();
        /* A game whose cursor wraps by itself has gone to the other end. */
        if (a.known && b.known && (turn > 0 ? b.x < a.x : b.x > a.x))
            step(down);
        return;
    }
    for (i = 0; i < 100 && step(back); i++)
        ;
    if (!step(down))
        for (i = 0; i < 100 && step(up); i++)
            ;
}

static void play(const struct input *in)
{
    bool untangling = games[fe->game].g == &untangle;
    if (in->what == IN_TURN) {
        if (untangling && !fe->dragging)
            /* Its arrows jump about by geometry; this visits every point. */
            press(in->turn > 0 ? CURSOR_SELECT2 : CURSOR_SELECT2 | MOD_SHFT);
        else if (in->held)
            press(in->turn > 0 ? CURSOR_DOWN : CURSOR_UP);
        else if (untangling)
            press(in->turn > 0 ? CURSOR_RIGHT : CURSOR_LEFT);
        else
            walk(in->turn);
        if (getenv("PUZZLES_TRACE")) {
            struct where c = cursor();
            fprintf(stderr, "cursor %d %d\n", c.x, c.y);
        }
    } else if (in->what == IN_SELECT || in->what == IN_HOLD) {
        bool had = cursor().known;
        press(in->what == IN_SELECT ? CURSOR_SELECT : CURSOR_SELECT2);
        if (untangling && in->what == IN_SELECT && had)
            fe->dragging = !fe->dragging;
    }
}

int main(void)
{
    char path[1024], name[32] = "";
    struct input in;
    FILE *f;
    int i;

    home = getenv("HOME");
    appdir = getenv("MOGRIX_APP_DIR");
    if (!home || !appdir) {
        fprintf(stderr, "puzzles: HOME and MOGRIX_APP_DIR must be set\n");
        return 1;
    }
    /* A player short of memory should end the app, not the player. */
    f = fopen("/proc/self/oom_score_adj", "w");
    if (!f || fputs("800", f) < 0 || fclose(f) != 0)
        perror("puzzles: oom_score_adj");
    setenv("PUZZLES_SHOW_CURSOR", "y", 1);
    setenv("PATTERN_DEFAULT", "10x10", 1);	/* 15x15 has 16 px cells */

    if (SDL_Init(SDL_INIT_VIDEO) < 0)
        fail("SDL_Init");
    if (TTF_Init() < 0)
        fail("TTF_Init");
    fe->window = SDL_CreateWindow("Puzzles", 0, 0, SCREEN_W, SCREEN_H,
                                  SDL_WINDOW_FULLSCREEN_DESKTOP);
    if (!fe->window)
        fail("SDL_CreateWindow");
    fe->px = snewn(SCREEN_W * SCREEN_H, uint32_t);
    memset(fe->px, 0, SCREEN_W * SCREEN_H * sizeof(uint32_t));
    fe->canvas = SDL_CreateRGBSurfaceWithFormatFrom(
        fe->px, SCREEN_W, SCREEN_H, 32, SCREEN_W * 4, SDL_PIXELFORMAT_ARGB8888);
    if (!fe->canvas)
        fail("SDL_CreateRGBSurfaceWithFormatFrom");
    unclip_all();
    fe->game = -1;

    home_path(path, sizeof(path), "current", "");
    f = fopen(path, "rb");
    if (f) {
        size_t n = fread(name, 1, sizeof(name) - 1, f);
        name[n] = '\0';
        fclose(f);
        for (i = 0; i < NGAMES; i++)
            if (!strcmp(name, games[i].file))
                open_game(i);
        if (fe->game < 0)
            fprintf(stderr, "puzzles: %s names no game: %s\n", path, name);
    }
    while (fe->game < 0)
        if (!choose_game())
            quit();
    full_redraw();

    for (;;) {
        int timeout = fe->timer ? 20 : 1000;
        if (fe->select_down && !fe->select_turned && !fe->hold_shown) {
            int left = (int)(fe->select_at + HOLD_MS - SDL_GetTicks());
            if (left <= 0) {
                fe->hold_shown = true;
                fe->dirty = true;
            } else
                timeout = min(timeout, left);
        }
        if (fe->dirty)
            show_game();
        if (next_input(&in, timeout)) {
            if (in.what == IN_BACK)
                game_menu();
            else if (in.what != IN_NONE) {
                play(&in);
                draw_extras();
            }
        }
        if (fe->timer) {
            Uint32 now = SDL_GetTicks();
            if (now - fe->last_tick >= 20) {
                float dt = (now - fe->last_tick) / 1000.0F;
                fe->last_tick = now;
                midend_timer(fe->me, dt);
            }
        }
    }
}
