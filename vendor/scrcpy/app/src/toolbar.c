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
    SC_TB_BTN_BACK = 0,
    SC_TB_BTN_HOME,
    SC_TB_BTN_RECENTS,
    SC_TB_BTN_POWER,
    SC_TB_BTN_VOL_DOWN,
    SC_TB_BTN_VOL_UP,
    SC_TB_BTN_APK,
    SC_TB_BTN_FILE,
};

struct sc_toolbar_btn_spec {
    enum android_keycode keycode;
    const char *name;
    bool is_file_action;
};

static const struct sc_toolbar_btn_spec sc_toolbar_specs[SC_TOOLBAR_BUTTON_COUNT] = {
    [SC_TB_BTN_BACK]     = { AKEYCODE_BACK,        "BACK",        false },
    [SC_TB_BTN_HOME]     = { AKEYCODE_HOME,        "HOME",        false },
    [SC_TB_BTN_RECENTS]  = { AKEYCODE_APP_SWITCH,  "APP_SWITCH",  false },
    [SC_TB_BTN_POWER]    = { AKEYCODE_POWER,       "POWER",       false },
    [SC_TB_BTN_VOL_DOWN] = { AKEYCODE_VOLUME_DOWN, "VOLUME_DOWN", false },
    [SC_TB_BTN_VOL_UP]   = { AKEYCODE_VOLUME_UP,   "VOLUME_UP",   false },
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
    tb->bar_rect = (SDL_FRect) { 0, 0, 0, 0 };
    for (int i = 0; i < SC_TOOLBAR_BUTTON_COUNT; ++i) {
        tb->btn_rects[i] = (SDL_FRect) { 0, 0, 0, 0 };
    }
    tb->scale = 1.0f;
    tb->hovered_idx = -1;
    tb->pressed_idx = -1;
    tb->key_down_sent = false;
}

uint16_t
sc_toolbar_get_pixel_height(const struct sc_toolbar *tb) {
    if (!tb->enabled) {
        return 0;
    }
    float density = sc_sdl_get_window_pixel_density(tb->window);
    if (density < 1.0f) {
        density = 1.0f;
    }
    return (uint16_t) (SC_TOOLBAR_LOGICAL_HEIGHT * density + 0.5f);
}

void
sc_toolbar_layout(struct sc_toolbar *tb, uint16_t win_w, uint16_t win_h) {
    if (!tb->enabled || win_w == 0 || win_h == 0) {
        tb->bar_rect = (SDL_FRect) { 0, 0, 0, 0 };
        for (int i = 0; i < SC_TOOLBAR_BUTTON_COUNT; ++i) {
            tb->btn_rects[i] = (SDL_FRect) { 0, 0, 0, 0 };
        }
        return;
    }

    float density = sc_sdl_get_window_pixel_density(tb->window);
    if (density < 1.0f) {
        density = 1.0f;
    }
    tb->scale = density;

    float bar_h = (float) sc_toolbar_get_pixel_height(tb);
    if (bar_h > win_h) {
        bar_h = (float) win_h;
    }
    tb->bar_rect = (SDL_FRect) {
        .x = 0.0f,
        .y = (float) win_h - bar_h,
        .w = (float) win_w,
        .h = bar_h,
    };

    float pad_x = 8.0f * density;
    float gap = 5.0f * density;
    float div_extra = 6.0f * density;
    float total_fixed = 2.0f * pad_x + (SC_TOOLBAR_BUTTON_COUNT - 1) * gap + div_extra;

    float avail = (float) win_w - total_fixed;
    if (avail < (float) SC_TOOLBAR_BUTTON_COUNT * 14.0f) {
        gap = 2.0f * density;
        pad_x = 3.0f * density;
        div_extra = 3.0f * density;
        avail = (float) win_w - (2.0f * pad_x + (SC_TOOLBAR_BUTTON_COUNT - 1) * gap + div_extra);
    }

    // Standard key buttons take weight 1.0; APK/FILE badges take weight 1.25
    float units = 6.0f + 2.5f;
    float unit_w = avail > 0.0f ? (avail / units) : 12.0f;
    float max_unit = 42.0f * density;
    if (unit_w > max_unit) {
        unit_w = max_unit;
    }

    float key_w = unit_w;
    float file_w = unit_w * 1.25f;
    float total_w = 6.0f * key_w + 2.0f * file_w
                  + (SC_TOOLBAR_BUTTON_COUNT - 1) * gap + div_extra;
    float start_x = ((float) win_w - total_w) * 0.5f;
    if (start_x < pad_x) {
        start_x = pad_x;
    }

    float btn_h = bar_h - 12.0f * density;
    if (btn_h < 18.0f) {
        btn_h = bar_h * 0.75f;
    }
    float btn_y = tb->bar_rect.y + (bar_h - btn_h) * 0.5f;

    float x = start_x;
    for (int i = 0; i < SC_TOOLBAR_BUTTON_COUNT; ++i) {
        float w = sc_toolbar_specs[i].is_file_action ? file_w : key_w;
        if (i == SC_TB_BTN_APK) {
            x += div_extra;
        }
        tb->btn_rects[i] = (SDL_FRect) {
            .x = (float) (int32_t) (x + 0.5f),
            .y = (float) (int32_t) (btn_y + 0.5f),
            .w = (float) (int32_t) (w + 0.5f),
            .h = (float) (int32_t) (btn_h + 0.5f),
        };
        x += w + gap;
    }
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
draw_icon_back(SDL_Renderer *r, SDL_FRect box, float s) {
    float cx = box.x + box.w * 0.5f;
    float cy = box.y + box.h * 0.5f;
    float size = fminf(box.w, box.h) * 0.27f;
    float t = fmaxf(1.5f, 1.8f * s);
    draw_thick_line(r, cx + size * 0.35f, cy - size, cx - size * 0.65f, cy, t);
    draw_thick_line(r, cx - size * 0.65f, cy, cx + size * 0.35f, cy + size, t);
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
draw_icon_recents(SDL_Renderer *r, SDL_FRect box, float s) {
    float side = fminf(box.w, box.h) * 0.44f;
    float x = box.x + (box.w - side) * 0.5f;
    float y = box.y + (box.h - side) * 0.5f;
    int px = (int) fmaxf(1.0f, roundf(1.5f * s));
    for (int i = 0; i < px; ++i) {
        SDL_FRect rc = {
            x + (float) i,
            y + (float) i,
            side - 2.0f * (float) i,
            side - 2.0f * (float) i,
        };
        SDL_RenderRect(r, &rc);
    }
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
    float u = fminf(box.w, box.h) * 0.24f;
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

    // 5 cols per char + 1 col spacing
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
    if (!tb->enabled || tb->bar_rect.w <= 0 || tb->bar_rect.h <= 0) {
        return;
    }

    // Background
    SDL_SetRenderDrawColor(renderer, 24, 26, 32, 255);
    SDL_RenderFillRect(renderer, &tb->bar_rect);

    // Top 1px separator
    SDL_SetRenderDrawColor(renderer, 48, 54, 68, 255);
    SDL_FRect border = {
        tb->bar_rect.x,
        tb->bar_rect.y,
        tb->bar_rect.w,
        fmaxf(1.0f, floorf(tb->scale + 0.5f)),
    };
    SDL_RenderFillRect(renderer, &border);

    // Vertical divider between Power/Volume and APK/FILE actions
    SDL_FRect last_key = tb->btn_rects[SC_TB_BTN_VOL_UP];
    SDL_FRect first_file = tb->btn_rects[SC_TB_BTN_APK];
    float div_x = (last_key.x + last_key.w + first_file.x) * 0.5f;
    SDL_FRect divider = {
        div_x,
        last_key.y + 4.0f * tb->scale,
        fmaxf(1.0f, floorf(tb->scale)),
        fmaxf(4.0f, last_key.h - 8.0f * tb->scale),
    };
    SDL_RenderFillRect(renderer, &divider);

    for (int i = 0; i < SC_TOOLBAR_BUTTON_COUNT; ++i) {
        SDL_FRect rc = tb->btn_rects[i];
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
            case SC_TB_BTN_BACK:
                draw_icon_back(renderer, rc, tb->scale);
                break;
            case SC_TB_BTN_HOME:
                draw_icon_home(renderer, rc, tb->scale);
                break;
            case SC_TB_BTN_RECENTS:
                draw_icon_recents(renderer, rc, tb->scale);
                break;
            case SC_TB_BTN_POWER:
                draw_icon_power(renderer, rc, tb->scale);
                break;
            case SC_TB_BTN_VOL_DOWN:
                draw_icon_speaker_sign(renderer, rc, tb->scale, false);
                break;
            case SC_TB_BTN_VOL_UP:
                draw_icon_speaker_sign(renderer, rc, tb->scale, true);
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
            float px = event->motion.x * tb->scale;
            float py = event->motion.y * tb->scale;
            int hit = point_in_rect(px, py, tb->bar_rect)
                    ? hit_test_button(tb, px, py)
                    : -1;
            if (hit != tb->hovered_idx) {
                tb->hovered_idx = hit;
                *needs_redraw = true;
            }
            return tb->pressed_idx != -1 || point_in_rect(px, py, tb->bar_rect);
        }

        case SDL_EVENT_MOUSE_BUTTON_DOWN: {
            if (event->button.button != SDL_BUTTON_LEFT) {
                return false;
            }
            float px = event->button.x * tb->scale;
            float py = event->button.y * tb->scale;
            if (!point_in_rect(px, py, tb->bar_rect)) {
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
            float px = event->button.x * tb->scale;
            float py = event->button.y * tb->scale;
            bool in_bar = point_in_rect(px, py, tb->bar_rect);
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
