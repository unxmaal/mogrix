/* look.h for Nuklear, included by gui_manager.cpp after nuklear.h. Part of the
   mogrix port of SDL Reader; AGPL-3.0. */
#ifndef MOGRIX_LOOK_NUKLEAR_H
#define MOGRIX_LOOK_NUKLEAR_H

#include "look.h"

namespace look
{
inline nk_color nk(int rgb)
{
    return nk_rgb(rgb >> 16 & 255, rgb >> 8 & 255, rgb & 255);
}

inline void fill(nk_command_buffer* canvas, struct nk_rect at, nk_color color)
{
    nk_fill_rect(canvas, at, 0, color);
}

/* No borders, no round corners, and nothing behind the controls: each row has
   its tile (see row). */
inline void style(nk_context* ctx)
{
    nk_color table[NK_COLOR_COUNT];
    for (nk_color& color : table)
        color = nk(kPanel);
    table[NK_COLOR_TEXT] = nk(kBone);
    table[NK_COLOR_WINDOW] = nk(kBack);
    table[NK_COLOR_SCROLLBAR_CURSOR] = table[NK_COLOR_SCROLLBAR_CURSOR_HOVER] =
        table[NK_COLOR_SCROLLBAR_CURSOR_ACTIVE] = nk(kBone);
    table[NK_COLOR_SCROLLBAR] = nk(kLine);
    nk_style_from_table(ctx, table);

    nk_style_window& window = ctx->style.window;
    window.padding = nk_vec2(kEdge, kEdge);
    window.spacing = nk_vec2(0, kGap);
    window.border = 0;
    window.rounding = 0;
    window.combo_border = 2;
    window.combo_border_color = nk(kBone);
    window.combo_padding = nk_vec2(4, 4);
    window.scrollbar_size = nk_vec2(8, 8);
    nk_style_scrollbar& bar = ctx->style.scrollv;
    bar.rounding = bar.rounding_cursor = bar.border = bar.border_cursor = 0;
    ctx->style.selectable.rounding = 0;
    ctx->style.text.padding = nk_vec2(0, 0);
    window.min_row_height_padding = 2;

    nk_style_combo& combo = ctx->style.combo;
    combo.rounding = combo.border = 0;
    combo.normal = combo.hover = combo.active = nk_style_item_hide();
    combo.button.normal = combo.button.hover = combo.button.active = nk_style_item_hide();
    combo.button.border = 0;
    combo.content_padding = nk_vec2(0, 0);
}

/* Nuklear leaves a line at the edge of a list open, and what is below shows. */
inline void behindList(nk_context* ctx)
{
    nk_command_buffer* canvas = nk_window_get_canvas(ctx);
    const struct nk_rect clip = canvas->clip;
    const struct nk_rect all = nk_window_get_bounds(ctx);
    nk_push_scissor(canvas, all);
    fill(canvas, all, nk(kBack));
    nk_push_scissor(canvas, clip);
}

/* The next line of a list is the one the wheel has come to. */
inline void light(nk_context* ctx)
{
    nk_style_selectable& line = ctx->style.selectable;
    line.normal = line.hover = line.pressed = line.normal_active = line.hover_active =
        line.pressed_active = nk_style_item_color(nk(kBone));
    line.text_normal = line.text_hover = line.text_pressed = line.text_normal_active =
        line.text_hover_active = line.text_pressed_active = nk(kBack);
}

inline void text(nk_command_buffer* canvas, const nk_font* font, float x, float y,
                 float w, const char* words, int ink, bool right = false)
{
    const nk_user_font* handle = &font->handle;
    const int length = nk_strlen(words);
    const float wide = handle->width(handle->userdata, handle->height, words, length);
    nk_draw_text(canvas, nk_rect(right ? x + w - wide : x, y, wide + 1, handle->height),
                 words, length, handle, nk_rgba(0, 0, 0, 0), nk(ink));
}

/* The name on a tile of bone, and beside it one large number on orange. */
inline void head(nk_context* ctx, const char* name, const char* label,
                 const char* number, const nk_font* bold, const nk_font* large)
{
    nk_layout_row_static(ctx, kHead + kGap, 480 - 2 * kEdge, 1);
    struct nk_rect at;
    nk_widget(&at, ctx);
    nk_command_buffer* canvas = nk_window_get_canvas(ctx);
    const float split = kSplit + kGap;
    fill(canvas, nk_rect(at.x, at.y, kSplit - kEdge, kHead), nk(kBone));
    text(canvas, large, at.x + 10, at.y + (kHead - large->handle.height) / 2,
         kSplit - kEdge, name, kBack);
    fill(canvas, nk_rect(split, at.y, 480 - kEdge - split, kHead), nk(kOrange));
    text(canvas, bold, split + 10, at.y + 1, 0, label, kBack);
    text(canvas, large, split + 8, at.y + kHead - large->handle.height + 4, 0, number, kBack);
}

/* The tile of a control, its name, and the ink for what follows beside it. The
   chosen one is of bone, and orange while the wheel moves what is in it. */
inline int row(nk_context* ctx, const char* name, bool chosen, bool held,
               const nk_font* bold)
{
    static const float columns[] = {118, 480 - 2 * kEdge - 118};
    nk_layout_row(ctx, NK_STATIC, 47, 2, columns);
    struct nk_rect at;
    nk_widget(&at, ctx);
    nk_command_buffer* canvas = nk_window_get_canvas(ctx);
    const int ink = chosen ? kBack : kBone;
    fill(canvas, nk_rect(at.x, at.y, 480 - 2 * kEdge, at.h), nk(held ? kOrange : chosen ? kBone : kPanel));
    text(canvas, bold, at.x + kEdge, at.y + (at.h - bold->handle.height) / 2, 0,
         name, chosen ? kBack : kMuted);

    nk_style_combo& combo = ctx->style.combo;
    combo.label_normal = combo.label_hover = combo.label_active = nk(ink);
    combo.button.text_normal = combo.button.text_hover = combo.button.text_active = nk(ink);
    return ink;
}

/* A value as a row of squares, and as a number. */
inline void squares(nk_context* ctx, int done, int all, const char* number,
                    bool chosen, bool held, const nk_font* bold)
{
    struct nk_rect at;
    nk_widget(&at, ctx);
    nk_command_buffer* canvas = nk_window_get_canvas(ctx);
    for (int i = 0; i < all; ++i)
        fill(canvas, nk_rect(at.x + i * kSquareStep, at.y + (at.h - kSquare) / 2,
                                     kSquare, kSquare), nk(i < done ? (held ? kBack : kOrange) : held ? kAmber : chosen ? kMuted : kLine));
    text(canvas, bold, at.x, at.y + (at.h - bold->handle.height) / 2, at.w - 8, number,
         chosen ? kBack : kBone, true);
}
} // namespace look

#endif
