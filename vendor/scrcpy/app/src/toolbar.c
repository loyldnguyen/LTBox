#include "toolbar.h"

#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "android/input.h"
#include "android/keycodes.h"
#include "control_msg.h"
#include "events.h"
#include "live_recorder.h"
#include "ui_font.h"
#include "util/log.h"
#include "util/sdl.h"

enum sc_toolbar_btn_id {
    // Bottom horizontal dock
    SC_TB_BTN_RECENTS = 0,
    SC_TB_BTN_HOME,
    SC_TB_BTN_BACK,
    // Left vertical dock (Hardware + Device/Window quick actions)
    SC_TB_BTN_POWER,
    SC_TB_BTN_VOL_UP,
    SC_TB_BTN_VOL_DOWN,
    SC_TB_BTN_SCR_PWR,
    SC_TB_BTN_ROTATE,
    SC_TB_BTN_PIN,
    // Right vertical dock (Files + Capture)
    SC_TB_BTN_APK,
    SC_TB_BTN_FILE,
    SC_TB_BTN_SHOT,
    SC_TB_BTN_REC,
};

enum sc_toolbar_dock_id {
    SC_TB_DOCK_BOTTOM = 0,
    SC_TB_DOCK_LEFT,
    SC_TB_DOCK_RIGHT,
};

enum sc_tb_kind {
    SC_TB_KIND_ANDROID_KEY = 0,
    SC_TB_KIND_FILE,
    SC_TB_KIND_ACTION,
};

struct sc_toolbar_btn_spec {
    enum android_keycode keycode;
    enum sc_tb_kind kind;
    const char *tooltip;
};

static const struct sc_toolbar_btn_spec sc_toolbar_specs[SC_TOOLBAR_BUTTON_COUNT] = {
    [SC_TB_BTN_RECENTS]  = { AKEYCODE_APP_SWITCH,  SC_TB_KIND_ANDROID_KEY, "Menu / Recents" },
    [SC_TB_BTN_HOME]     = { AKEYCODE_HOME,        SC_TB_KIND_ANDROID_KEY, "Home" },
    [SC_TB_BTN_BACK]     = { AKEYCODE_BACK,        SC_TB_KIND_ANDROID_KEY, "Back" },
    [SC_TB_BTN_POWER]    = { AKEYCODE_POWER,       SC_TB_KIND_ANDROID_KEY, "Power" },
    [SC_TB_BTN_VOL_UP]   = { AKEYCODE_VOLUME_UP,   SC_TB_KIND_ANDROID_KEY, "Volume Up" },
    [SC_TB_BTN_VOL_DOWN] = { AKEYCODE_VOLUME_DOWN, SC_TB_KIND_ANDROID_KEY, "Volume Down" },
    [SC_TB_BTN_SCR_PWR]  = { AKEYCODE_UNKNOWN,     SC_TB_KIND_ACTION,      "Device Screen Off/On" },
    [SC_TB_BTN_ROTATE]   = { AKEYCODE_UNKNOWN,     SC_TB_KIND_ACTION,      "Rotate Screen" },
    [SC_TB_BTN_PIN]      = { AKEYCODE_UNKNOWN,     SC_TB_KIND_ACTION,      "Pin Always on Top" },
    [SC_TB_BTN_APK]      = { AKEYCODE_UNKNOWN,     SC_TB_KIND_FILE,        "Install APK" },
    [SC_TB_BTN_FILE]     = { AKEYCODE_UNKNOWN,     SC_TB_KIND_FILE,        "Send File to Download" },
    [SC_TB_BTN_SHOT]     = { AKEYCODE_UNKNOWN,     SC_TB_KIND_ACTION,      "Screenshot PNG" },
    [SC_TB_BTN_REC]      = { AKEYCODE_UNKNOWN,     SC_TB_KIND_ACTION,      "Record Video MP4" },
};

static bool
is_button_enabled(const struct sc_toolbar *tb, int idx) {
    if (idx < 0 || idx >= SC_TOOLBAR_BUTTON_COUNT) {
        return false;
    }
    switch (idx) {
        case SC_TB_BTN_PIN:
        case SC_TB_BTN_SHOT:
            return true;
        case SC_TB_BTN_REC:
            return tb->live_recorder != NULL;
        case SC_TB_BTN_APK:
        case SC_TB_BTN_FILE:
            return tb->fp != NULL;
        default:
            return tb->controller != NULL && !tb->camera;
    }
}

static bool
is_button_toggled(const struct sc_toolbar *tb, int idx) {
    switch (idx) {
        case SC_TB_BTN_SCR_PWR:
            return tb->display_power_off;
        case SC_TB_BTN_PIN:
            return tb->always_on_top;
        case SC_TB_BTN_REC:
            return tb->live_recorder && sc_live_recorder_is_recording(tb->live_recorder);
        default:
            return false;
    }
}

static void
send_toolbar_keycode(struct sc_toolbar *tb, int idx,
                     enum android_keyevent_action action) {
    if (!is_button_enabled(tb, idx)
            || sc_toolbar_specs[idx].kind != SC_TB_KIND_ANDROID_KEY) {
        return;
    }

    struct sc_control_msg msg;
    msg.type = SC_CONTROL_MSG_TYPE_INJECT_KEYCODE;
    msg.inject_keycode.action = action;
    msg.inject_keycode.keycode = sc_toolbar_specs[idx].keycode;
    msg.inject_keycode.metastate = 0;
    msg.inject_keycode.repeat = 0;

    if (!sc_controller_push_msg(tb->controller, &msg)) {
        LOGW("Toolbar could not inject key %s", sc_toolbar_specs[idx].tooltip);
    }
}

static void
send_simple_control(struct sc_toolbar *tb, enum sc_control_msg_type type) {
    if (!tb->controller || tb->camera) {
        return;
    }
    struct sc_control_msg msg = { .type = type };
    if (!sc_controller_push_msg(tb->controller, &msg)) {
        LOGW("Toolbar control message failed");
    }
}

static void
trigger_action_button(struct sc_toolbar *tb, int idx) {
    switch (idx) {
        case SC_TB_BTN_SCR_PWR:
            if (!tb->controller || tb->camera) {
                break;
            }
            tb->display_power_off = !tb->display_power_off;
            {
                struct sc_control_msg msg;
                msg.type = SC_CONTROL_MSG_TYPE_SET_DISPLAY_POWER;
                msg.set_display_power.on = !tb->display_power_off;
                if (!sc_controller_push_msg(tb->controller, &msg)) {
                    tb->display_power_off = !tb->display_power_off;
                    sc_toolbar_show_toast(tb, "Screen power failed");
                } else {
                    tb->dirty = true;
                    sc_toolbar_show_toast(tb, tb->display_power_off
                                                  ? "Device screen OFF"
                                                  : "Device screen ON");
                }
            }
            break;

        case SC_TB_BTN_ROTATE:
            send_simple_control(tb, SC_CONTROL_MSG_TYPE_ROTATE_DEVICE);
            sc_toolbar_show_toast(tb, "Rotate requested");
            break;

        case SC_TB_BTN_PIN:
            if (tb->window) {
                bool next = !tb->always_on_top;
                if (SDL_SetWindowAlwaysOnTop(tb->window, next)) {
                    tb->always_on_top = next;
                    tb->dirty = true;
                    sc_toolbar_show_toast(tb, next ? "Pinned on top" : "Unpinned");
                } else {
                    sc_toolbar_show_toast(tb, "Pin not supported");
                }
            }
            break;

        case SC_TB_BTN_SHOT:
            tb->screenshot_requested = true;
            break;

        case SC_TB_BTN_REC:
            if (!tb->live_recorder) {
                break;
            }
            if (sc_live_recorder_is_recording(tb->live_recorder)) {
                char name[96];
                if (sc_live_recorder_stop(tb->live_recorder, name, sizeof(name))) {
                    tb->dirty = true;
                    char msg[128];
                    snprintf(msg, sizeof(msg), "Saved %.60s", name);
                    sc_toolbar_show_toast(tb, msg);
                }
            } else {
                if (sc_live_recorder_start(tb->live_recorder, NULL, 0)) {
                    send_simple_control(tb, SC_CONTROL_MSG_TYPE_RESET_VIDEO);
                    tb->dirty = true;
                    sc_toolbar_show_toast(tb, "Recording MP4...");
                } else {
                    sc_toolbar_show_toast(tb, "Record failed");
                }
            }
            break;

        default:
            break;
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
                struct sc_live_recorder *live_recorder, bool enabled,
                bool camera, bool initial_always_on_top) {
    memset(tb, 0, sizeof(*tb));
    tb->window = window;
    tb->controller = controller;
    tb->fp = fp;
    tb->live_recorder = live_recorder;
    tb->enabled = enabled;
    tb->camera = camera;
    tb->always_on_top = initial_always_on_top;
    tb->scale = 1.0f;
    tb->hovered_idx = -1;
    tb->pressed_idx = -1;
    tb->dirty = true;
}

void
sc_toolbar_destroy(struct sc_toolbar *tb) {
    if (!tb) {
        return;
    }
    if (tb->tex_bottom) {
        SDL_DestroyTexture(tb->tex_bottom);
        tb->tex_bottom = NULL;
    }
    if (tb->tex_left) {
        SDL_DestroyTexture(tb->tex_left);
        tb->tex_left = NULL;
    }
    if (tb->tex_right) {
        SDL_DestroyTexture(tb->tex_right);
        tb->tex_right = NULL;
    }
    tb->tex_bottom_w = 0;
    tb->tex_bottom_h = 0;
    tb->tex_left_w = 0;
    tb->tex_left_h = 0;
    tb->tex_right_w = 0;
    tb->tex_right_h = 0;
    tb->dirty = true;
}

void
sc_toolbar_show_toast(struct sc_toolbar *tb, const char *text) {
    if (!tb || !text) {
        return;
    }
    snprintf(tb->toast_text, sizeof(tb->toast_text), "%s", text);
    tb->toast_until = sc_tick_now() + SC_TICK_FROM_MS(3500);
    tb->dirty = true;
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

static SDL_FRect
offset_rect(SDL_FRect r, float ox, float oy) {
    return (SDL_FRect) {
        .x = r.x - ox,
        .y = r.y - oy,
        .w = r.w,
        .h = r.h,
    };
}

static float
layout_vertical_rail(SDL_FRect rail_rect, float density, int first_idx, int count,
                     int group1_count, SDL_FRect *btn_rects) {
    if (rail_rect.w <= 0.0f || rail_rect.h <= 0.0f || count <= 0) {
        for (int i = 0; i < count; ++i) {
            btn_rects[first_idx + i] = (SDL_FRect) { 0, 0, 0, 0 };
        }
        return -1.0f;
    }

    float pad_x = 5.0f * density;
    float btn_w = rail_rect.w - 2.0f * pad_x;
    if (btn_w < 14.0f) {
        btn_w = rail_rect.w * 0.8f;
    }

    float pad_y = 8.0f * density;
    float gap_y = 6.0f * density;
    float div_extra = (group1_count > 0 && group1_count < count) ? 6.0f * density : 0.0f;
    float fixed_gaps = (float) (count - 1) * gap_y + div_extra;
    float avail_h = rail_rect.h - 2.0f * pad_y - fixed_gaps;
    if (avail_h < (float) count * 14.0f) {
        gap_y = 3.0f * density;
        pad_y = 3.0f * density;
        div_extra = (group1_count > 0 && group1_count < count) ? 3.0f * density : 0.0f;
        fixed_gaps = (float) (count - 1) * gap_y + div_extra;
        avail_h = rail_rect.h - 2.0f * pad_y - fixed_gaps;
    }

    float max_h = 38.0f * density;
    float btn_h = avail_h > 0.0f ? (avail_h / (float) count) : 16.0f;
    if (btn_h > max_h) {
        btn_h = max_h;
    }

    float total_h = (float) count * btn_h + fixed_gaps;
    float start_y = rail_rect.y + (rail_rect.h - total_h) * 0.5f;
    if (start_y < rail_rect.y + 2.0f) {
        start_y = rail_rect.y + 2.0f;
    }
    float btn_x = rail_rect.x + (rail_rect.w - btn_w) * 0.5f;

    float divider_y = -1.0f;
    float y = start_y;
    for (int i = 0; i < count; ++i) {
        if (i == group1_count && div_extra > 0.0f) {
            divider_y = y + (div_extra - gap_y) * 0.5f;
            y += div_extra;
        }
        btn_rects[first_idx + i] = align_rect(btn_x, y, btn_w, btn_h);
        y += btn_h + gap_y;
    }
    return divider_y;
}

void
sc_toolbar_layout(struct sc_toolbar *tb, uint16_t win_w, uint16_t win_h) {
    tb->left_divider_y = -1.0f;
    tb->right_divider_y = -1.0f;
    tb->dirty = true;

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
        side_w = (float) (win_w / 2u);
    }

    tb->bottom_rect = (SDL_FRect) {
        .x = 0.0f,
        .y = rail_h,
        .w = (float) win_w,
        .h = bottom_h,
    };

    if (side_w > 0.0f) {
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
    } else {
        tb->left_rect = (SDL_FRect) { 0, 0, 0, 0 };
        tb->right_rect = (SDL_FRect) { 0, 0, 0, 0 };
    }

    // Bottom bar: Menu - Home - Back centered horizontally
    float btn_h = bottom_h - 12.0f * density;
    if (btn_h < 18.0f) {
        btn_h = bottom_h * 0.75f;
    }
    float by = tb->bottom_rect.y + (bottom_h - btn_h) * 0.5f;

    float gap_x = 12.0f * density;
    float nav_avail = (float) win_w - 24.0f * density - 2.0f * gap_x;
    if (nav_avail < 3.0f * 20.0f) {
        gap_x = 4.0f * density;
        nav_avail = (float) win_w - 16.0f * density - 2.0f * gap_x;
    }
    float btn_w = nav_avail > 0.0f ? (nav_avail / 3.0f) : 22.0f;
    if (btn_w > 60.0f * density) {
        btn_w = 60.0f * density;
    }
    float total_nav_w = 3.0f * btn_w + 2.0f * gap_x;
    float bx = ((float) win_w - total_nav_w) * 0.5f;
    if (bx < 8.0f * density) {
        bx = 8.0f * density;
    }
    for (int i = 0; i < 3; ++i) {
        tb->btn_rects[SC_TB_BTN_RECENTS + i] = align_rect(bx, by, btn_w, btn_h);
        bx += btn_w + gap_x;
    }

    // Left vertical dock (6 buttons: 3 hardware + 3 device/window actions)
    tb->left_divider_y = layout_vertical_rail(
        tb->left_rect, density, SC_TB_BTN_POWER, 6, 3, tb->btn_rects);

    // Right vertical dock (4 buttons: 2 file actions + 2 capture actions)
    tb->right_divider_y = layout_vertical_rail(
        tb->right_rect, density, SC_TB_BTN_APK, 4, 2, tb->btn_rects);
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
    SDL_FPoint pts[2048];
    int count = 0;
    int r_ceil = (int) ceilf(outer);
    int gap_half_dx = (int) (thickness * 1.4f + 1.0f);
    for (int dy = -r_ceil; dy <= r_ceil; ++dy) {
        for (int dx = -r_ceil; dx <= r_ceil; ++dx) {
            if (top_gap && dy < 0 && abs(dx) <= gap_half_dx) {
                continue;
            }
            float dist = sqrtf((float) (dx * dx + dy * dy));
            if (dist >= inner && dist <= outer) {
                pts[count++] = (SDL_FPoint) { cx + (float) dx, cy + (float) dy };
                if (count == 2048) {
                    SDL_RenderPoints(r, pts, count);
                    count = 0;
                }
            }
        }
    }
    if (count > 0) {
        SDL_RenderPoints(r, pts, count);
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

    SDL_FRect body = {
        cx - u * 1.25f,
        cy - u * 0.42f,
        u * 0.45f,
        u * 0.84f,
    };
    SDL_RenderFillRect(r, &body);

    draw_thick_line(r, cx - u * 0.85f, cy - u * 0.42f,
                    cx - u * 0.30f, cy - u * 0.88f, t);
    draw_thick_line(r, cx - u * 0.30f, cy - u * 0.88f,
                    cx - u * 0.30f, cy + u * 0.88f, t);
    draw_thick_line(r, cx - u * 0.85f, cy + u * 0.42f,
                    cx - u * 0.30f, cy + u * 0.88f, t);

    float sx = cx + u * 0.65f;
    float arm = u * 0.48f;
    draw_thick_line(r, sx - arm, cy, sx + arm, cy, t);
    if (plus) {
        draw_thick_line(r, sx, cy - arm, sx, cy + arm, t);
    }
}

static void
draw_tooltip(const struct sc_toolbar *tb, SDL_Renderer *r, int idx) {
    const char *tip = sc_toolbar_specs[idx].tooltip;
    if (!tip || !tip[0]) {
        return;
    }

    float s = tb->scale;
    int ps = (int) fmaxf(1.0f, roundf(s * 1.15f));
    float tw = (float) sc_ui_text_width(ps, tip);
    float th = (float) sc_ui_text_height(ps);
    float pw = tw + 12.0f * s;
    float ph = th + 8.0f * s;
    float win_w = tb->bottom_rect.w;
    float win_h = tb->bottom_rect.y + tb->bottom_rect.h;
    SDL_FRect b = tb->btn_rects[idx];

    float x = 0.0f;
    float y = 0.0f;
    if (idx <= SC_TB_BTN_BACK) {
        x = b.x + (b.w - pw) * 0.5f;
        y = tb->bottom_rect.y - ph - 6.0f * s;
    } else if (idx <= SC_TB_BTN_PIN) {
        x = tb->left_rect.x + tb->left_rect.w + 6.0f * s;
        y = b.y + (b.h - ph) * 0.5f;
    } else {
        x = tb->right_rect.x - pw - 6.0f * s;
        y = b.y + (b.h - ph) * 0.5f;
    }

    if (x < 4.0f) {
        x = 4.0f;
    }
    if (x + pw > win_w - 4.0f) {
        x = fmaxf(4.0f, win_w - pw - 4.0f);
    }
    if (y < 4.0f) {
        y = 4.0f;
    }
    if (y + ph > win_h - 4.0f) {
        y = fmaxf(4.0f, win_h - ph - 4.0f);
    }

    SDL_FRect box = align_rect(x, y, pw, ph);
    SDL_SetRenderDrawColor(r, 17, 24, 39, 245);
    SDL_RenderFillRect(r, &box);
    SDL_SetRenderDrawColor(r, 75, 85, 99, 255);
    SDL_RenderRect(r, &box);
    SDL_SetRenderDrawColor(r, 249, 250, 251, 255);
    sc_ui_draw_text(r, box.x + 6.0f * s, box.y + 4.0f * s, ps, tip);
}

static void
draw_bottom_status(const struct sc_toolbar *tb, SDL_Renderer *r,
                   float ox, float oy) {
    bool recording = tb->last_recording;
    bool has_toast = tb->last_toast_active;

    if (!recording && !has_toast) {
        return;
    }

    float s = tb->scale;
    int ps = (int) fmaxf(1.0f, roundf(s * 1.15f));
    float bar_right = tb->bottom_rect.w - 8.0f * s;
    float min_x = tb->btn_rects[SC_TB_BTN_BACK].x
                + tb->btn_rects[SC_TB_BTN_BACK].w + 8.0f * s;
    float cy = tb->bottom_rect.y + tb->bottom_rect.h * 0.5f;

    char buf[128];
    if (recording) {
        uint32_t sec = tb->last_rec_sec;
        snprintf(buf, sizeof(buf), "REC %02u:%02u", sec / 60u, sec % 60u);
    } else {
        snprintf(buf, sizeof(buf), "%s", tb->toast_text);
    }

    float avail = bar_right - min_x;
    if (avail < 36.0f * s) {
        return;
    }

    float tw = (float) sc_ui_text_width(ps, buf);
    float th = (float) sc_ui_text_height(ps);
    float pw = tw + 12.0f * s;
    if (pw > avail) {
        ps = 1;
        tw = (float) sc_ui_text_width(ps, buf);
        th = (float) sc_ui_text_height(ps);
        pw = tw + 8.0f * s;
        if (pw > avail) {
            return;
        }
    }
    float ph = th + 8.0f * s;
    SDL_FRect pill = align_rect(bar_right - pw - ox, cy - ph * 0.5f - oy, pw, ph);

    if (recording) {
        SDL_SetRenderDrawColor(r, 153, 27, 27, 255);
        SDL_RenderFillRect(r, &pill);
        SDL_SetRenderDrawColor(r, 239, 68, 68, 255);
    } else {
        SDL_SetRenderDrawColor(r, 30, 41, 59, 255);
        SDL_RenderFillRect(r, &pill);
        SDL_SetRenderDrawColor(r, 59, 130, 246, 255);
    }
    SDL_RenderRect(r, &pill);
    SDL_SetRenderDrawColor(r, 248, 250, 252, 255);
    sc_ui_draw_text(r, pill.x + (pill.w - tw) * 0.5f,
                    pill.y + (pill.h - th) * 0.5f, ps, buf);
}

static void
draw_button(const struct sc_toolbar *tb, SDL_Renderer *r, int i,
            float ox, float oy) {
    SDL_FRect raw_rc = tb->btn_rects[i];
    if (raw_rc.w <= 0.0f || raw_rc.h <= 0.0f) {
        return;
    }
    SDL_FRect rc = offset_rect(raw_rc, ox, oy);

    bool enabled = is_button_enabled(tb, i);
    bool toggled = enabled && is_button_toggled(tb, i);
    bool pressed = enabled && tb->pressed_idx == i;
    bool hovered = enabled && tb->hovered_idx == i;
    bool is_file = sc_toolbar_specs[i].kind == SC_TB_KIND_FILE;
    bool is_rec_active = (i == SC_TB_BTN_REC && toggled);

    if (!enabled) {
        SDL_SetRenderDrawColor(r, 29, 32, 40, 255);
    } else if (is_rec_active) {
        SDL_SetRenderDrawColor(r, 185, 28, 28, 255);
    } else if (pressed) {
        SDL_SetRenderDrawColor(r, 37, 99, 235, 255);
    } else if (toggled) {
        SDL_SetRenderDrawColor(r, 29, 78, 216, 255);
    } else if (hovered) {
        SDL_SetRenderDrawColor(r, 54, 62, 82, 255);
    } else if (is_file) {
        SDL_SetRenderDrawColor(r, 34, 43, 62, 255);
    } else {
        SDL_SetRenderDrawColor(r, 38, 42, 54, 255);
    }
    SDL_RenderFillRect(r, &rc);

    if (is_rec_active) {
        SDL_SetRenderDrawColor(r, 248, 113, 113, 255);
    } else if (pressed || toggled) {
        SDL_SetRenderDrawColor(r, 96, 165, 250, 255);
    } else if (hovered) {
        SDL_SetRenderDrawColor(r, 88, 102, 134, 255);
    } else if (enabled && is_file) {
        SDL_SetRenderDrawColor(r, 59, 98, 168, 255);
    } else {
        SDL_SetRenderDrawColor(r, 54, 60, 76, 255);
    }
    SDL_RenderRect(r, &rc);

    if (enabled) {
        SDL_SetRenderDrawColor(r, 243, 244, 246, 255);
    } else {
        SDL_SetRenderDrawColor(r, 107, 114, 128, 255);
    }

    switch (i) {
        case SC_TB_BTN_RECENTS:
            draw_icon_menu_bars(r, rc, tb->scale);
            break;
        case SC_TB_BTN_HOME:
            draw_icon_home(r, rc, tb->scale);
            break;
        case SC_TB_BTN_BACK:
            draw_icon_back(r, rc, tb->scale);
            break;
        case SC_TB_BTN_POWER:
            draw_icon_power(r, rc, tb->scale);
            break;
        case SC_TB_BTN_VOL_UP:
            draw_icon_speaker_sign(r, rc, tb->scale, true);
            break;
        case SC_TB_BTN_VOL_DOWN:
            draw_icon_speaker_sign(r, rc, tb->scale, false);
            break;
        case SC_TB_BTN_SCR_PWR:
            sc_ui_draw_text_centered(r, rc, 2, "SCR");
            break;
        case SC_TB_BTN_ROTATE:
            sc_ui_draw_text_centered(r, rc, 2, "ROT");
            break;
        case SC_TB_BTN_PIN:
            sc_ui_draw_text_centered(r, rc, 2, "PIN");
            break;
        case SC_TB_BTN_APK:
            sc_ui_draw_text_centered(r, rc, 2, "APK");
            break;
        case SC_TB_BTN_FILE:
            sc_ui_draw_text_centered(r, rc, 2, "FILE");
            break;
        case SC_TB_BTN_SHOT:
            sc_ui_draw_text_centered(r, rc, 2, "SHOT");
            break;
        case SC_TB_BTN_REC:
            sc_ui_draw_text_centered(r, rc, 2, "REC");
            break;
        default:
            break;
    }
}

static void
render_dock_contents(const struct sc_toolbar *tb, SDL_Renderer *r,
                     enum sc_toolbar_dock_id dock_id, float ox, float oy) {
    float border_px = fmaxf(1.0f, floorf(tb->scale + 0.5f));
    SDL_FRect dock_rect;
    int first_btn;
    int last_btn;

    if (dock_id == SC_TB_DOCK_BOTTOM) {
        dock_rect = tb->bottom_rect;
        first_btn = SC_TB_BTN_RECENTS;
        last_btn = SC_TB_BTN_BACK;
    } else if (dock_id == SC_TB_DOCK_LEFT) {
        dock_rect = tb->left_rect;
        first_btn = SC_TB_BTN_POWER;
        last_btn = SC_TB_BTN_PIN;
    } else {
        dock_rect = tb->right_rect;
        first_btn = SC_TB_BTN_APK;
        last_btn = SC_TB_BTN_REC;
    }

    SDL_FRect bg = offset_rect(dock_rect, ox, oy);
    SDL_SetRenderDrawColor(r, 24, 26, 32, 255);
    SDL_RenderFillRect(r, &bg);

    SDL_SetRenderDrawColor(r, 48, 54, 68, 255);
    if (dock_id == SC_TB_DOCK_BOTTOM && dock_rect.h > border_px) {
        SDL_FRect sep = { bg.x, bg.y, bg.w, border_px };
        SDL_RenderFillRect(r, &sep);
    } else if (dock_id == SC_TB_DOCK_LEFT && dock_rect.w > border_px) {
        SDL_FRect sep = { bg.x + bg.w - border_px, bg.y, border_px, bg.h };
        SDL_RenderFillRect(r, &sep);
        if (tb->left_divider_y > 0.0f) {
            SDL_FRect d = {
                bg.x + 8.0f * tb->scale,
                tb->left_divider_y - oy,
                bg.w - 16.0f * tb->scale,
                border_px,
            };
            SDL_RenderFillRect(r, &d);
        }
    } else if (dock_id == SC_TB_DOCK_RIGHT && dock_rect.w > border_px) {
        SDL_FRect sep = { bg.x, bg.y, border_px, bg.h };
        SDL_RenderFillRect(r, &sep);
        if (tb->right_divider_y > 0.0f) {
            SDL_FRect d = {
                bg.x + 8.0f * tb->scale,
                tb->right_divider_y - oy,
                bg.w - 16.0f * tb->scale,
                border_px,
            };
            SDL_RenderFillRect(r, &d);
        }
    }

    for (int i = first_btn; i <= last_btn; ++i) {
        draw_button(tb, r, i, ox, oy);
    }

    if (dock_id == SC_TB_DOCK_BOTTOM) {
        draw_bottom_status(tb, r, ox, oy);
    }
}

static bool
ensure_dock_texture(struct sc_toolbar *tb, SDL_Renderer *r,
                    SDL_Texture **tex, int *tw, int *th, SDL_FRect rect) {
    int w = (int) rect.w;
    int h = (int) rect.h;
    if (w <= 0 || h <= 0) {
        if (*tex) {
            SDL_DestroyTexture(*tex);
            *tex = NULL;
            *tw = 0;
            *th = 0;
        }
        return false;
    }

    if (*tex && *tw == w && *th == h) {
        return true;
    }

    if (*tex) {
        SDL_DestroyTexture(*tex);
        *tex = NULL;
    }

    SDL_Texture *created = SDL_CreateTexture(r, SDL_PIXELFORMAT_RGBA8888,
                                             SDL_TEXTUREACCESS_TARGET, w, h);
    if (!created) {
        *tw = 0;
        *th = 0;
        return false;
    }
    SDL_SetTextureBlendMode(created, SDL_BLENDMODE_NONE);
    SDL_SetTextureScaleMode(created, SDL_SCALEMODE_NEAREST);
    *tex = created;
    *tw = w;
    *th = h;
    tb->dirty = true;
    return true;
}

static void
render_dock(struct sc_toolbar *tb, SDL_Renderer *r,
            enum sc_toolbar_dock_id dock_id, SDL_FRect rect,
            SDL_Texture **tex, int *tw, int *th, bool rebuild) {
    if (rect.w <= 0.0f || rect.h <= 0.0f) {
        ensure_dock_texture(tb, r, tex, tw, th, rect);
        return;
    }

    if (ensure_dock_texture(tb, r, tex, tw, th, rect)) {
        if (rebuild || tb->dirty) {
            if (SDL_SetRenderTarget(r, *tex)) {
                render_dock_contents(tb, r, dock_id, rect.x, rect.y);
                SDL_SetRenderTarget(r, NULL);
            } else {
                render_dock_contents(tb, r, dock_id, 0.0f, 0.0f);
                return;
            }
        }
        SDL_RenderTexture(r, *tex, NULL, &rect);
    } else {
        render_dock_contents(tb, r, dock_id, 0.0f, 0.0f);
    }
}

void
sc_toolbar_render(struct sc_toolbar *tb, SDL_Renderer *renderer) {
    if (!tb->enabled) {
        return;
    }

    bool recording = tb->live_recorder
                  && sc_live_recorder_is_recording(tb->live_recorder);
    uint32_t rec_sec = recording
                     ? sc_live_recorder_elapsed_sec(tb->live_recorder)
                     : 0;
    bool toast_active = tb->toast_text[0] && sc_tick_now() < tb->toast_until;

    if (recording != tb->last_recording
            || (recording && rec_sec != tb->last_rec_sec)
            || toast_active != tb->last_toast_active) {
        tb->dirty = true;
    }
    tb->last_recording = recording;
    tb->last_rec_sec = rec_sec;
    tb->last_toast_active = toast_active;

    bool rebuild = tb->dirty;
    render_dock(tb, renderer, SC_TB_DOCK_LEFT, tb->left_rect,
                &tb->tex_left, &tb->tex_left_w, &tb->tex_left_h, rebuild);
    render_dock(tb, renderer, SC_TB_DOCK_RIGHT, tb->right_rect,
                &tb->tex_right, &tb->tex_right_w, &tb->tex_right_h, rebuild);
    render_dock(tb, renderer, SC_TB_DOCK_BOTTOM, tb->bottom_rect,
                &tb->tex_bottom, &tb->tex_bottom_w, &tb->tex_bottom_h, rebuild);
    tb->dirty = false;

    if (tb->hovered_idx >= 0) {
        draw_tooltip(tb, renderer, tb->hovered_idx);
    }
}

static bool
point_in_rect(float px, float py, SDL_FRect rc) {
    return rc.w > 0.0f && rc.h > 0.0f
        && px >= rc.x && px < rc.x + rc.w
        && py >= rc.y && py < rc.y + rc.h;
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
        tb->dirty = true;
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
        case SDL_EVENT_RENDER_TARGETS_RESET:
            tb->dirty = true;
            *needs_redraw = true;
            return false;

        case SDL_EVENT_RENDER_DEVICE_RESET:
            sc_toolbar_destroy(tb);
            *needs_redraw = true;
            return false;

        case SDL_EVENT_WINDOW_MOUSE_LEAVE:
        case SDL_EVENT_WINDOW_FOCUS_LOST:
            if (tb->hovered_idx != -1) {
                tb->hovered_idx = -1;
                tb->dirty = true;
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
                tb->dirty = true;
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
                tb->dirty = true;
                *needs_redraw = true;
                if (sc_toolbar_specs[hit].kind == SC_TB_KIND_ANDROID_KEY) {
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
                if (hit == was_pressed) {
                    if (sc_toolbar_specs[hit].kind == SC_TB_KIND_FILE) {
                        open_file_picker(tb, hit);
                    } else if (sc_toolbar_specs[hit].kind == SC_TB_KIND_ACTION) {
                        trigger_action_button(tb, hit);
                    }
                }
            }

            tb->pressed_idx = -1;
            tb->dirty = true;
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
