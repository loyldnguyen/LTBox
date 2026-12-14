#include "toolbar.h"

#include <assert.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>

#include "android/input.h"
#include "android/keycodes.h"
#include "control_msg.h"
#include "events.h"
#include "util/log.h"
#include "util/sdl.h"

enum sc_toolbar_btn_id {
    // Bottom navigation dock: Menu (3 bars) - Home - Back
    SC_TB_BTN_RECENTS = 0,
    SC_TB_BTN_HOME,
    SC_TB_BTN_BACK,
    // Left vertical dock: Power - Vol+ - Vol-
    SC_TB_BTN_POWER,
    SC_TB_BTN_VOL_UP,
    SC_TB_BTN_VOL_DOWN,
    // Right vertical dock: APK install - File transfer
    SC_TB_BTN_APK,
    SC_TB_BTN_FILE,
};

struct sc_toolbar_btn_spec {
    enum android_keycode keycode;
    const char *name;
    bool is_file_action;
};

static const struct sc_toolbar_btn_spec sc_toolbar_specs[SC_TOOLBAR_BUTTON_COUNT] = {
    [SC_TB_BTN_RECENTS]  = { AKEYCODE_APP_SWITCH,  "APP_SWITCH",  false },
    [SC_TB_BTN_HOME]     = { AKEYCODE_HOME,        "HOME",        false },
    [SC_TB_BTN_BACK]     = { AKEYCODE_BACK,        "BACK",        false },
    [SC_TB_BTN_POWER]    = { AKEYCODE_POWER,       "POWER",       false },
    [SC_TB_BTN_VOL_UP]   = { AKEYCODE_VOLUME_UP,   "VOLUME_UP",   false },
    [SC_TB_BTN_VOL_DOWN] = { AKEYCODE_VOLUME_DOWN, "VOLUME_DOWN", false },
    [SC_TB_BTN_APK]      = { AKEYCODE_UNKNOWN,     "APK",         true  },
    [SC_TB_BTN_FILE]     = { AKEYCODE_UNKNOWN,     "FILE",        true  },
};

static bool
is_button_enabled(const struct sc_toolbar *tb, int idx) {
    if (idx < 0 || idx >= SC_TOOLBAR_BUTTON_COUNT) {
        return false;
    }
    if (sc_toolbar_specs[idx].is_file_action) {
        return tb->fp != NULL;
    }
    return tb->controller != NULL && !tb->camera;
}

static void
send_toolbar_keycode(struct sc_toolbar *tb, int idx,
                     enum android_keyevent_action action) {
    if (!is_button_enabled(tb, idx) || sc_toolbar_specs[idx].is_file_action) {
        return;
    }

    struct sc_control_msg msg;
    msg.type = SC_CONTROL_MSG_TYPE_INJECT_KEYCODE;
    msg.inject_keycode.action = action;
    msg.inject_keycode.keycode = sc_toolbar_specs[idx].keycode;
    msg.inject_keycode.metastate = 0;
    msg.inject_keycode.repeat = 0;

    if (!sc_controller_push_msg(tb->controller, &msg)) {
        LOGW("Toolbar could not inject %s", sc_toolbar_specs[idx].name);
    }
}

static void SDLCALL
on_files_picked(void *userdata, const char * const *filelist, int filter) {
    (void) filter;

    if (!filelist) {
        LOGW("File picker failed: %s", SDL_GetError());
        return;
    }
    if (!filelist[0]) {
        return;
    }

    uint32_t event_type = (uint32_t) (uintptr_t) userdata;
    for (size_t i = 0; filelist[i] != NULL; ++i) {
        char *copy = strdup(filelist[i]);
        if (!copy) {
            LOG_OOM();
            break;
        }
        if (!sc_push_event_with_data(event_type, copy)) {
            free(copy);
        }
    }
}

static void
open_file_picker(struct sc_toolbar *tb, int idx) {
    if (!tb->fp) {
        return;
    }

    if (idx == SC_TB_BTN_APK) {
        static const SDL_DialogFileFilter apk_filters[] = {
            { "Android Package (*.apk)", "apk" },
        };
        SDL_ShowOpenFileDialog(on_files_picked,
                               (void *) (uintptr_t) SC_EVENT_TOOLBAR_APK_PICKED,
                               tb->window, apk_filters, 1, NULL, true);
    } else if (idx == SC_TB_BTN_FILE) {
        SDL_ShowOpenFileDialog(on_files_picked,
                               (void *) (uintptr_t) SC_EVENT_TOOLBAR_FILE_PICKED,
                               tb->window, NULL, 0, NULL, true);
    }
}

void
sc_toolbar_init(struct sc_toolbar *tb, SDL_Window *window,
                struct sc_controller *controller, struct sc_file_pusher *fp,
                bool enabled, bool camera) {
    tb->window = window;
    tb->controller = controller;
    tb->fp = fp;
    tb->enabled = enabled;
    tb->camera = camera;
    tb->bottom_rect = (SDL_FRect) { 0, 0, 0, 0 };
    tb->left_rect = (SDL_FRect) { 0, 0, 0, 0 };
    tb->right_rect = (SDL_FRect) { 0, 0, 0, 0 };
    for (int i = 0; i < SC_TOOLBAR_BUTTON_COUNT; ++i) {
        tb->btn_rects[i] = (SDL_FRect) { 0, 0, 0, 0 };
    }
    tb->scale = 1.0f;
    tb->hovered_idx = -1;
    tb->pressed_idx = -1;
    tb->key_down_sent = false;
}

static float
get_density(const struct sc_toolbar *tb) {
    float density = sc_sdl_get_window_pixel_density(tb->window);
    return density < 1.0f ? 1.0f : density;
}

uint16_t
sc_toolbar_get_bottom_pixel_height(const struct sc_toolbar *tb) {
    if (!tb->enabled) {
        return 0;
    }
    return (uint16_t) (SC_TOOLBAR_BOTTOM_HEIGHT * get_density(tb) + 0.5f);
}

uint16_t
sc_toolbar_get_side_pixel_width(const struct sc_toolbar *tb) {
    if (!tb->enabled) {
        return 0;
    }
    return (uint16_t) (SC_TOOLBAR_SIDE_WIDTH * get_density(tb) + 0.5f);
}

static SDL_FRect
align_rect(float x, float y, float w, float h) {
    return (SDL_FRect) {
        .x = (float) (int32_t) (x + 0.5f),
        .y = (float) (int32_t) (y + 0.5f),
        .w = (float) (int32_t) (w + 0.5f),
        .h = (float) (int32_t) (h + 0.5f),
    };
}

static void
layout_vertical_rail(SDL_FRect rail_rect, float density, int first_idx, int count,
                     SDL_FRect *btn_rects) {
    if (rail_rect.w <= 0.0f || rail_rect.h <= 0.0f || count <= 0) {
        for (int i = 0; i < count; ++i) {
            btn_rects[first_idx + i] = (SDL_FRect) { 0, 0, 0, 0 };
        }
        return;
    }

    float pad_x = 6.0f * density;
    float btn_w = rail_rect.w - 2.0f * pad_x;
    if (btn_w < 14.0f) {
        btn_w = rail_rect.w * 0.8f;
    }

    float pad_y = 10.0f * density;
    float gap_y = 10.0f * density;
    float avail_h = rail_rect.h - 2.0f * pad_y - (float) (count - 1) * gap_y;
    if (avail_h < (float) count * 16.0f) {
        gap_y = 4.0f * density;
        pad_y = 4.0f * density;
        avail_h = rail_rect.h - 2.0f * pad_y - (float) (count - 1) * gap_y;
    }

    float max_h = 44.0f * density;
    float btn_h = avail_h > 0.0f ? (avail_h / (float) count) : 20.0f;
    if (btn_h > max_h) {
        btn_h = max_h;
    }

    float total_h = (float) count * btn_h + (float) (count - 1) * gap_y;
    float start_y = rail_rect.y + (rail_rect.h - total_h) * 0.5f;
    if (start_y < rail_rect.y + 2.0f) {
        start_y = rail_rect.y + 2.0f;
    }
    float btn_x = rail_rect.x + (rail_rect.w - btn_w) * 0.5f;

    float y = start_y;
    for (int i = 0; i < count; ++i) {
        btn_rects[first_idx + i] = align_rect(btn_x, y, btn_w, btn_h);
        y += btn_h + gap_y;
    }
}

void
sc_toolbar_layout(struct sc_toolbar *tb, uint16_t win_w, uint16_t win_h) {
    if (!tb->enabled || win_w == 0 || win_h == 0) {
        tb->bottom_rect = (SDL_FRect) { 0, 0, 0, 0 };
        tb->left_rect = (SDL_FRect) { 0, 0, 0, 0 };
        tb->right_rect = (SDL_FRect) { 0, 0, 0, 0 };
        for (int i = 0; i < SC_TOOLBAR_BUTTON_COUNT; ++i) {
            tb->btn_rects[i] = (SDL_FRect) { 0, 0, 0, 0 };
        }
        return;
    }

    float density = get_density(tb);
    tb->scale = density;

    float bottom_h = (float) sc_toolbar_get_bottom_pixel_height(tb);
    if (bottom_h > (float) win_h) {
        bottom_h = (float) win_h;
    }
    float rail_h = (float) win_h - bottom_h;
    if (rail_h < 0.0f) {
        rail_h = 0.0f;
    }

    float side_w = (float) sc_toolbar_get_side_pixel_width(tb);
    if (2.0f * side_w > (float) win_w) {
        side_w = (float) win_w * 0.5f;
    }

    tb->bottom_rect = (SDL_FRect) {
        .x = 0.0f,
        .y = rail_h,
        .w = (float) win_w,
        .h = bottom_h,
    };
    tb->left_rect = (SDL_FRect) {
        .x = 0.0f,
        .y = 0.0f,
        .w = side_w,
        .h = rail_h,
    };
    tb->right_rect = (SDL_FRect) {
        .x = (float) win_w - side_w,
        .y = 0.0f,
        .w = side_w,
        .h = rail_h,
    };

    // Bottom horizontal dock: Menu (3 bars) - Home - Back centered horizontally
    float gap_x = 12.0f * density;
    float pad_x = 12.0f * density;
    float avail_w = (float) win_w - 2.0f * pad_x - 2.0f * gap_x;
    if (avail_w < 3.0f * 20.0f) {
        gap_x = 4.0f * density;
        pad_x = 4.0f * density;
        avail_w = (float) win_w - 2.0f * pad_x - 2.0f * gap_x;
    }
    float max_btn_w = 64.0f * density;
    float btn_w = avail_w > 0.0f ? (avail_w / 3.0f) : 24.0f;
    if (btn_w > max_btn_w) {
        btn_w = max_btn_w;
    }
    float btn_h = bottom_h - 12.0f * density;
    if (btn_h < 18.0f) {
        btn_h = bottom_h * 0.75f;
    }
    float total_w = 3.0f * btn_w + 2.0f * gap_x;
    float bx = ((float) win_w - total_w) * 0.5f;
    if (bx < pad_x) {
        bx = pad_x;
    }
    float by = tb->bottom_rect.y + (bottom_h - btn_h) * 0.5f;
    for (int i = 0; i < 3; ++i) {
        tb->btn_rects[SC_TB_BTN_RECENTS + i] = align_rect(bx, by, btn_w, btn_h);
        bx += btn_w + gap_x;
    }

    // Left vertical dock: Power - Vol+ - Vol-
    layout_vertical_rail(tb->left_rect, density, SC_TB_BTN_POWER, 3,
                         tb->btn_rects);

    // Right vertical dock: APK - FILE
    layout_vertical_rail(tb->right_rect, density, SC_TB_BTN_APK, 2,
                         tb->btn_rects);
}

static void
draw_thick_line(SDL_Renderer *r, float x1, float y1, float x2, float y2,
                float thickness) {
    SDL_RenderLine(r, x1, y1, x2, y2);
    if (thickness >= 1.8f) {
        SDL_RenderLine(r, x1 + 1.0f, y1, x2 + 1.0f, y2);
        SDL_RenderLine(r, x1, y1 + 1.0f, x2, y2 + 1.0f);
    }
    if (thickness >= 2.8f) {
        SDL_RenderLine(r, x1 - 1.0f, y1, x2 - 1.0f, y2);
        SDL_RenderLine(r, x1, y1 - 1.0f, x2, y2 - 1.0f);
    }
}

static void
draw_circle_outline(SDL_Renderer *r, float cx, float cy, float radius,
                    float thickness, bool top_gap) {
    float outer = radius + thickness * 0.5f;
    float inner = radius - thickness * 0.5f;
    if (inner < 0.0f) {
        inner = 0.0f;
    }
    int r_ceil = (int) ceilf(outer);
    for (int dy = -r_ceil; dy <= r_ceil; ++dy) {
        for (int dx = -r_ceil; dx <= r_ceil; ++dx) {
            if (top_gap && dy < 0 && abs(dx) <= (int) (thickness * 1.4f + 1.0f)) {
                continue;
            }
            float dist = sqrtf((float) (dx * dx + dy * dy));
            if (dist >= inner && dist <= outer) {
                SDL_RenderPoint(r, cx + (float) dx, cy + (float) dy);
            }
        }
    }
}

static void
draw_icon_menu_bars(SDL_Renderer *r, SDL_FRect box, float s) {
    float cx = box.x + box.w * 0.5f;
    float cy = box.y + box.h * 0.5f;
    float bar_w = fmaxf(8.0f, fminf(box.w, box.h) * 0.52f);
    float bar_h = fmaxf(2.0f, roundf(1.8f * s));
    float spacing = fmaxf(4.0f, fminf(box.w, box.h) * 0.20f);
    float x = (float) (int32_t) (cx - bar_w * 0.5f + 0.5f);

    for (int i = -1; i <= 1; ++i) {
        SDL_FRect bar = {
            x,
            (float) (int32_t) (cy + (float) i * spacing - bar_h * 0.5f + 0.5f),
            bar_w,
            bar_h,
        };
        SDL_RenderFillRect(r, &bar);
    }
}

static void
draw_icon_home(SDL_Renderer *r, SDL_FRect box, float s) {
    float cx = box.x + box.w * 0.5f;
    float cy = box.y + box.h * 0.5f;
    float radius = fminf(box.w, box.h) * 0.25f;
    float t = fmaxf(1.5f, 1.8f * s);
    draw_circle_outline(r, cx, cy, radius, t, false);
}

static void
draw_icon_back(SDL_Renderer *r, SDL_FRect box, float s) {
    float cx = box.x + box.w * 0.5f;
    float cy = box.y + box.h * 0.5f;
    float size = fminf(box.w, box.h) * 0.27f;
    float t = fmaxf(1.5f, 1.8f * s);
    draw_thick_line(r, cx + size * 0.35f, cy - size, cx - size * 0.65f, cy, t);
    draw_thick_line(r, cx - size * 0.65f, cy, cx + size * 0.35f, cy + size, t);
}

static void
draw_icon_power(SDL_Renderer *r, SDL_FRect box, float s) {
    float cx = box.x + box.w * 0.5f;
    float cy = box.y + box.h * 0.52f;
    float radius = fminf(box.w, box.h) * 0.25f;
    float t = fmaxf(1.5f, 1.8f * s);
    draw_circle_outline(r, cx, cy, radius, t, true);
    draw_thick_line(r, cx, cy - radius * 1.15f, cx, cy - radius * 0.05f, t);
}

static void
draw_icon_speaker_sign(SDL_Renderer *r, SDL_FRect box, float s, bool plus) {
    float cx = box.x + box.w * 0.5f;
    float cy = box.y + box.h * 0.5f;
    float u = fminf(box.w, box.h) * 0.23f;
    float t = fmaxf(1.5f, 1.6f * s);

    // Speaker body (left)
    SDL_FRect body = {
        cx - u * 1.25f,
        cy - u * 0.42f,
        u * 0.45f,
        u * 0.84f,
    };
    SDL_RenderFillRect(r, &body);

    // Speaker cone
    draw_thick_line(r, cx - u * 0.85f, cy - u * 0.42f,
                    cx - u * 0.30f, cy - u * 0.88f, t);
    draw_thick_line(r, cx - u * 0.30f, cy - u * 0.88f,
                    cx - u * 0.30f, cy + u * 0.88f, t);
    draw_thick_line(r, cx - u * 0.85f, cy + u * 0.42f,
                    cx - u * 0.30f, cy + u * 0.88f, t);

    // Minus or Plus sign on the right
    float sx = cx + u * 0.65f;
    float arm = u * 0.48f;
    draw_thick_line(r, sx - arm, cy, sx + arm, cy, t);
    if (plus) {
        draw_thick_line(r, sx, cy - arm, sx, cy + arm, t);
    }
}

static const uint8_t *
bitmap_glyph_5x7(char c) {
    static const uint8_t G_A[7] = { 0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11 };
    static const uint8_t G_P[7] = { 0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10 };
    static const uint8_t G_K[7] = { 0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11 };
    static const uint8_t G_F[7] = { 0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10 };
    static const uint8_t G_I[7] = { 0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E };
    static const uint8_t G_L[7] = { 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F };
    static const uint8_t G_E[7] = { 0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F };
    switch (c) {
        case 'A': return G_A;
        case 'P': return G_P;
        case 'K': return G_K;
        case 'F': return G_F;
        case 'I': return G_I;
        case 'L': return G_L;
        case 'E': return G_E;
        default: return NULL;
    }
}

static void
draw_bitmap_label(SDL_Renderer *r, SDL_FRect box, const char *text) {
    size_t len = strlen(text);
    if (!len) {
        return;
    }

    int cols_total = (int) (len * 5 + (len - 1));
    int ps = (int) ((box.w * 0.74f) / (float) cols_total);
    int ps_h = (int) ((box.h * 0.56f) / 7.0f);
    if (ps_h < ps) {
        ps = ps_h;
    }
    if (ps < 1) {
        ps = 1;
    }

    float text_w = (float) (cols_total * ps);
    float text_h = (float) (7 * ps);
    float x0 = (float) (int32_t) (box.x + (box.w - text_w) * 0.5f + 0.5f);
    float y0 = (float) (int32_t) (box.y + (box.h - text_h) * 0.5f + 0.5f);

    for (size_t i = 0; i < len; ++i) {
        const uint8_t *rows = bitmap_glyph_5x7(text[i]);
        if (!rows) {
            continue;
        }
        float gx = x0 + (float) (i * 6 * (size_t) ps);
        for (int row = 0; row < 7; ++row) {
            for (int col = 0; col < 5; ++col) {
                if (rows[row] & (1u << (4 - col))) {
                    SDL_FRect px = {
                        gx + (float) (col * ps),
                        y0 + (float) (row * ps),
                        (float) ps,
                        (float) ps,
                    };
                    SDL_RenderFillRect(r, &px);
                }
            }
        }
    }
}

void
sc_toolbar_render(const struct sc_toolbar *tb, SDL_Renderer *renderer) {
    if (!tb->enabled) {
        return;
    }

    // Dock backgrounds
    SDL_SetRenderDrawColor(renderer, 24, 26, 32, 255);
    if (tb->left_rect.w > 0 && tb->left_rect.h > 0) {
        SDL_RenderFillRect(renderer, &tb->left_rect);
    }
    if (tb->right_rect.w > 0 && tb->right_rect.h > 0) {
        SDL_RenderFillRect(renderer, &tb->right_rect);
    }
    if (tb->bottom_rect.w > 0 && tb->bottom_rect.h > 0) {
        SDL_RenderFillRect(renderer, &tb->bottom_rect);
    }

    // 1px separators framing the video area
    float border_px = fmaxf(1.0f, floorf(tb->scale + 0.5f));
    SDL_SetRenderDrawColor(renderer, 48, 54, 68, 255);
    if (tb->left_rect.w > border_px && tb->left_rect.h > 0) {
        SDL_FRect sep_l = {
            tb->left_rect.x + tb->left_rect.w - border_px,
            tb->left_rect.y,
            border_px,
            tb->left_rect.h,
        };
        SDL_RenderFillRect(renderer, &sep_l);
    }
    if (tb->right_rect.w > border_px && tb->right_rect.h > 0) {
        SDL_FRect sep_r = {
            tb->right_rect.x,
            tb->right_rect.y,
            border_px,
            tb->right_rect.h,
        };
        SDL_RenderFillRect(renderer, &sep_r);
    }
    if (tb->bottom_rect.w > 0 && tb->bottom_rect.h > border_px) {
        SDL_FRect sep_b = {
            tb->bottom_rect.x,
            tb->bottom_rect.y,
            tb->bottom_rect.w,
            border_px,
        };
        SDL_RenderFillRect(renderer, &sep_b);
    }

    for (int i = 0; i < SC_TOOLBAR_BUTTON_COUNT; ++i) {
        SDL_FRect rc = tb->btn_rects[i];
        if (rc.w <= 0 || rc.h <= 0) {
            continue;
        }
        bool enabled = is_button_enabled(tb, i);
        bool pressed = enabled && tb->pressed_idx == i;
        bool hovered = enabled && tb->hovered_idx == i;
        bool is_file = sc_toolbar_specs[i].is_file_action;

        if (!enabled) {
            SDL_SetRenderDrawColor(renderer, 29, 32, 40, 255);
        } else if (pressed) {
            SDL_SetRenderDrawColor(renderer, 37, 99, 235, 255);
        } else if (hovered) {
            SDL_SetRenderDrawColor(renderer, 54, 62, 82, 255);
        } else if (is_file) {
            SDL_SetRenderDrawColor(renderer, 34, 43, 62, 255);
        } else {
            SDL_SetRenderDrawColor(renderer, 38, 42, 54, 255);
        }
        SDL_RenderFillRect(renderer, &rc);

        if (pressed) {
            SDL_SetRenderDrawColor(renderer, 96, 165, 250, 255);
        } else if (hovered) {
            SDL_SetRenderDrawColor(renderer, 88, 102, 134, 255);
        } else if (enabled && is_file) {
            SDL_SetRenderDrawColor(renderer, 59, 98, 168, 255);
        } else {
            SDL_SetRenderDrawColor(renderer, 54, 60, 76, 255);
        }
        SDL_RenderRect(renderer, &rc);

        if (enabled) {
            SDL_SetRenderDrawColor(renderer, 243, 244, 246, 255);
        } else {
            SDL_SetRenderDrawColor(renderer, 107, 114, 128, 255);
        }

        switch (i) {
            case SC_TB_BTN_RECENTS:
                draw_icon_menu_bars(renderer, rc, tb->scale);
                break;
            case SC_TB_BTN_HOME:
                draw_icon_home(renderer, rc, tb->scale);
                break;
            case SC_TB_BTN_BACK:
                draw_icon_back(renderer, rc, tb->scale);
                break;
            case SC_TB_BTN_POWER:
                draw_icon_power(renderer, rc, tb->scale);
                break;
            case SC_TB_BTN_VOL_UP:
                draw_icon_speaker_sign(renderer, rc, tb->scale, true);
                break;
            case SC_TB_BTN_VOL_DOWN:
                draw_icon_speaker_sign(renderer, rc, tb->scale, false);
                break;
            case SC_TB_BTN_APK:
                draw_bitmap_label(renderer, rc, "APK");
                break;
            case SC_TB_BTN_FILE:
                draw_bitmap_label(renderer, rc, "FILE");
                break;
            default:
                break;
        }
    }
}

static bool
point_in_rect(float px, float py, SDL_FRect rc) {
    return px >= rc.x && px < rc.x + rc.w && py >= rc.y && py < rc.y + rc.h;
}

static bool
point_in_toolbar(const struct sc_toolbar *tb, float px, float py) {
    return point_in_rect(px, py, tb->bottom_rect)
        || point_in_rect(px, py, tb->left_rect)
        || point_in_rect(px, py, tb->right_rect);
}

static int
hit_test_button(const struct sc_toolbar *tb, float px, float py) {
    for (int i = 0; i < SC_TOOLBAR_BUTTON_COUNT; ++i) {
        if (point_in_rect(px, py, tb->btn_rects[i])) {
            return i;
        }
    }
    return -1;
}

static void
release_held_key(struct sc_toolbar *tb, bool *needs_redraw) {
    if (tb->key_down_sent && tb->pressed_idx >= 0) {
        send_toolbar_keycode(tb, tb->pressed_idx, AKEY_EVENT_ACTION_UP);
        tb->key_down_sent = false;
    }
    if (tb->pressed_idx != -1) {
        tb->pressed_idx = -1;
        *needs_redraw = true;
    }
}

bool
sc_toolbar_handle_event(struct sc_toolbar *tb, const SDL_Event *event,
                        bool *needs_redraw) {
    *needs_redraw = false;
    if (!tb->enabled) {
        return false;
    }

    switch (event->type) {
        case SDL_EVENT_WINDOW_MOUSE_LEAVE:
        case SDL_EVENT_WINDOW_FOCUS_LOST:
            if (tb->hovered_idx != -1) {
                tb->hovered_idx = -1;
                *needs_redraw = true;
            }
            release_held_key(tb, needs_redraw);
            return false;

        case SDL_EVENT_MOUSE_MOTION: {
            float density = get_density(tb);
            float px = event->motion.x * density;
            float py = event->motion.y * density;
            int hit = point_in_toolbar(tb, px, py)
                    ? hit_test_button(tb, px, py)
                    : -1;
            if (hit != tb->hovered_idx) {
                tb->hovered_idx = hit;
                *needs_redraw = true;
            }
            return tb->pressed_idx != -1 || point_in_toolbar(tb, px, py);
        }

        case SDL_EVENT_MOUSE_BUTTON_DOWN: {
            if (event->button.button != SDL_BUTTON_LEFT) {
                return false;
            }
            float density = get_density(tb);
            float px = event->button.x * density;
            float py = event->button.y * density;
            if (!point_in_toolbar(tb, px, py)) {
                return false;
            }
            int hit = hit_test_button(tb, px, py);
            if (hit >= 0 && is_button_enabled(tb, hit)) {
                tb->pressed_idx = hit;
                *needs_redraw = true;
                if (!sc_toolbar_specs[hit].is_file_action) {
                    send_toolbar_keycode(tb, hit, AKEY_EVENT_ACTION_DOWN);
                    tb->key_down_sent = true;
                }
            }
            return true;
        }

        case SDL_EVENT_MOUSE_BUTTON_UP: {
            if (event->button.button != SDL_BUTTON_LEFT) {
                return false;
            }
            float density = get_density(tb);
            float px = event->button.x * density;
            float py = event->button.y * density;
            bool in_bar = point_in_toolbar(tb, px, py);
            int was_pressed = tb->pressed_idx;

            if (was_pressed == -1) {
                return in_bar;
            }

            if (tb->key_down_sent) {
                send_toolbar_keycode(tb, was_pressed, AKEY_EVENT_ACTION_UP);
                tb->key_down_sent = false;
            } else {
                int hit = in_bar ? hit_test_button(tb, px, py) : -1;
                if (hit == was_pressed && sc_toolbar_specs[hit].is_file_action) {
                    open_file_picker(tb, hit);
                }
            }

            tb->pressed_idx = -1;
            *needs_redraw = true;
            return true;
        }

        default:
            return false;
    }
}

void
sc_toolbar_handle_picked_file(struct sc_toolbar *tb, const SDL_Event *event) {
    char *file = event->user.data1;
    if (!file) {
        return;
    }

    if (!tb->fp) {
        free(file);
        return;
    }

    enum sc_file_pusher_action action =
        event->type == SC_EVENT_TOOLBAR_APK_PICKED
            ? SC_FILE_PUSHER_ACTION_INSTALL_APK
            : SC_FILE_PUSHER_ACTION_PUSH_FILE;

    // sc_file_pusher_request takes ownership on success, so free only on failure
    if (!sc_file_pusher_request(tb->fp, action, file)) {
        free(file);
    }
}
