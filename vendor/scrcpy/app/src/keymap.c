#include "keymap.h"

#include <errno.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

#ifdef _WIN32
# include <direct.h>
#endif

#include "android/input.h"
#include "control_msg.h"
#include "screen.h"
#include "ui_font.h"
#include "util/log.h"
#include "util/sdl.h"

#define SC_KM_PTR_WASD     UINT64_C(0x1001)
#define SC_KM_PTR_AIM      UINT64_C(0x1002)
#define SC_KM_PTR_LMB      UINT64_C(0x1003)
#define SC_KM_PTR_RMB      UINT64_C(0x1004)
#define SC_KM_PTR_KEY_BASE UINT64_C(0x1010)

enum {
    KM_DRAG_NONE = -1,
    KM_DRAG_WASD = -2,
    KM_DRAG_AIM  = -3,
    KM_DRAG_LMB  = -4,
    KM_DRAG_RMB  = -5,
};

static float
clamp01(float v) {
    if (v < 0.01f) {
        return 0.01f;
    }
    if (v > 0.99f) {
        return 0.99f;
    }
    return v;
}

static struct sc_keymap_preset *
active_preset(struct sc_keymap *km) {
    if (km->mode == SC_KEYMAP_FPS) {
        return &km->presets[0];
    }
    if (km->mode == SC_KEYMAP_TPS) {
        return &km->presets[1];
    }
    return NULL;
}

static const struct sc_keymap_preset *
active_preset_const(const struct sc_keymap *km) {
    if (km->mode == SC_KEYMAP_FPS) {
        return &km->presets[0];
    }
    if (km->mode == SC_KEYMAP_TPS) {
        return &km->presets[1];
    }
    return NULL;
}

static void
init_default_fps(struct sc_keymap_preset *p) {
    memset(p, 0, sizeof(*p));
    p->wasd_x = 0.16f;
    p->wasd_y = 0.72f;
    p->wasd_r = 0.10f;
    p->aim_x = 0.68f;
    p->aim_y = 0.44f;
    p->lmb_x = 0.86f;
    p->lmb_y = 0.72f;
    p->rmb_x = 0.89f;
    p->rmb_y = 0.52f;
    p->sensitivity = 1.0f;

    struct {
        SDL_Scancode sc;
        const char *lbl;
        float x;
        float y;
    } defs[SC_KEYMAP_MAX_BINDINGS] = {
        { SDL_SCANCODE_SPACE, "SPACE", 0.92f, 0.36f }, // Jump / Vault
        { SDL_SCANCODE_C,     "C",     0.83f, 0.87f }, // Crouch
        { SDL_SCANCODE_Z,     "Z",     0.92f, 0.87f }, // Prone
        { SDL_SCANCODE_R,     "R",     0.75f, 0.87f }, // Reload
        { SDL_SCANCODE_F,     "F",     0.67f, 0.64f }, // Loot / Door / Vehicle
        { SDL_SCANCODE_Q,     "Q",     0.12f, 0.38f }, // Lean L
        { SDL_SCANCODE_E,     "E",     0.22f, 0.38f }, // Lean R
        { SDL_SCANCODE_G,     "G",     0.67f, 0.87f }, // Grenade
        { SDL_SCANCODE_1,     "1",     0.42f, 0.90f }, // Weapon 1
        { SDL_SCANCODE_2,     "2",     0.54f, 0.90f }, // Weapon 2
        { SDL_SCANCODE_3,     "3",     0.32f, 0.89f }, // Heal / Med
        { SDL_SCANCODE_TAB,   "TAB",   0.11f, 0.88f }, // Backpack
    };
    for (int i = 0; i < SC_KEYMAP_MAX_BINDINGS; ++i) {
        p->keys[i].scancode = defs[i].sc;
        snprintf(p->keys[i].label, sizeof(p->keys[i].label), "%s", defs[i].lbl);
        p->keys[i].x = defs[i].x;
        p->keys[i].y = defs[i].y;
    }
}

static void
init_default_tps(struct sc_keymap_preset *p) {
    memset(p, 0, sizeof(*p));
    p->wasd_x = 0.17f;
    p->wasd_y = 0.73f;
    p->wasd_r = 0.10f;
    p->aim_x = 0.62f;
    p->aim_y = 0.44f;
    p->lmb_x = 0.86f;
    p->lmb_y = 0.78f;
    p->rmb_x = 0.92f;
    p->rmb_y = 0.64f;
    p->sensitivity = 1.0f;

    struct {
        SDL_Scancode sc;
        const char *lbl;
        float x;
        float y;
    } defs[SC_KEYMAP_MAX_BINDINGS] = {
        { SDL_SCANCODE_SPACE, "SPACE", 0.92f, 0.49f }, // Jump / Glide
        { SDL_SCANCODE_E,     "E",     0.78f, 0.68f }, // Skill / Elemental
        { SDL_SCANCODE_Q,     "Q",     0.73f, 0.82f }, // Burst / Ultimate
        { SDL_SCANCODE_R,     "R",     0.83f, 0.56f }, // Aim / Reload
        { SDL_SCANCODE_F,     "F",     0.67f, 0.56f }, // Interact
        { SDL_SCANCODE_C,     "C",     0.15f, 0.45f }, // Walk / Crouch
        { SDL_SCANCODE_G,     "G",     0.66f, 0.78f }, // Gadget
        { SDL_SCANCODE_1,     "1",     0.91f, 0.22f }, // Slot 1
        { SDL_SCANCODE_2,     "2",     0.91f, 0.31f }, // Slot 2
        { SDL_SCANCODE_3,     "3",     0.91f, 0.40f }, // Slot 3
        { SDL_SCANCODE_4,     "4",     0.81f, 0.22f }, // Slot 4
        { SDL_SCANCODE_TAB,   "TAB",   0.10f, 0.14f }, // Map / Menu
    };
    for (int i = 0; i < SC_KEYMAP_MAX_BINDINGS; ++i) {
        p->keys[i].scancode = defs[i].sc;
        snprintf(p->keys[i].label, sizeof(p->keys[i].label), "%s", defs[i].lbl);
        p->keys[i].x = defs[i].x;
        p->keys[i].y = defs[i].y;
    }
}

static void
ensure_dir_exists(const char *path) {
#ifdef _WIN32
    _mkdir(path);
#else
    mkdir(path, 0755);
#endif
}

static bool
get_config_path(enum sc_keymap_mode mode, char *out, size_t out_size) {
    const char *tag = (mode == SC_KEYMAP_FPS) ? "fps" : "tps";
    char base[512];
#ifdef _WIN32
    const char *appdata = getenv("APPDATA");
    if (!appdata || !appdata[0]) {
        appdata = getenv("USERPROFILE");
    }
    if (!appdata || !appdata[0]) {
        return false;
    }
    snprintf(base, sizeof(base), "%s\\ltbox", appdata);
    ensure_dir_exists(base);
    snprintf(out, out_size, "%s\\scrcpy-keymap-%s.cfg", base, tag);
#else
    const char *home = getenv("HOME");
    if (!home || !home[0]) {
        return false;
    }
    snprintf(base, sizeof(base), "%s/.config", home);
    ensure_dir_exists(base);
    snprintf(base, sizeof(base), "%s/.config/ltbox", home);
    ensure_dir_exists(base);
    snprintf(out, out_size, "%s/scrcpy-keymap-%s.cfg", base, tag);
#endif
    return true;
}

static void
preset_load(struct sc_keymap_preset *p, enum sc_keymap_mode mode) {
    char path[640];
    if (!get_config_path(mode, path, sizeof(path))) {
        return;
    }
    FILE *fp = fopen(path, "r");
    if (!fp) {
        return;
    }

    char line[128];
    while (fgets(line, sizeof(line), fp)) {
        char name[16];
        float a = 0.0f;
        float b = 0.0f;
        float c = 0.0f;
        if (sscanf(line, "WASD %f %f %f", &a, &b, &c) == 3) {
            p->wasd_x = clamp01(a);
            p->wasd_y = clamp01(b);
            if (c >= 0.04f && c <= 0.25f) {
                p->wasd_r = c;
            }
        } else if (sscanf(line, "AIM %f %f", &a, &b) == 2) {
            p->aim_x = clamp01(a);
            p->aim_y = clamp01(b);
        } else if (sscanf(line, "LMB %f %f", &a, &b) == 2) {
            p->lmb_x = clamp01(a);
            p->lmb_y = clamp01(b);
        } else if (sscanf(line, "RMB %f %f", &a, &b) == 2) {
            p->rmb_x = clamp01(a);
            p->rmb_y = clamp01(b);
        } else if (sscanf(line, "SENS %f", &a) == 1) {
            if (a >= 0.2f && a <= 4.0f) {
                p->sensitivity = a;
            }
        } else if (sscanf(line, "KEY %15s %f %f", name, &a, &b) == 3) {
            for (int i = 0; i < SC_KEYMAP_MAX_BINDINGS; ++i) {
                if (strcmp(p->keys[i].label, name) == 0) {
                    p->keys[i].x = clamp01(a);
                    p->keys[i].y = clamp01(b);
                    break;
                }
            }
        }
    }
    fclose(fp);
}

static void
preset_save(const struct sc_keymap_preset *p, enum sc_keymap_mode mode) {
    char path[640];
    if (!get_config_path(mode, path, sizeof(path))) {
        return;
    }
    FILE *fp = fopen(path, "w");
    if (!fp) {
        return;
    }
    fprintf(fp, "WASD %.4f %.4f %.4f\n", p->wasd_x, p->wasd_y, p->wasd_r);
    fprintf(fp, "AIM %.4f %.4f\n", p->aim_x, p->aim_y);
    fprintf(fp, "LMB %.4f %.4f\n", p->lmb_x, p->lmb_y);
    fprintf(fp, "RMB %.4f %.4f\n", p->rmb_x, p->rmb_y);
    fprintf(fp, "SENS %.3f\n", p->sensitivity);
    for (int i = 0; i < SC_KEYMAP_MAX_BINDINGS; ++i) {
        fprintf(fp, "KEY %s %.4f %.4f\n",
                p->keys[i].label, p->keys[i].x, p->keys[i].y);
    }
    fclose(fp);
}

static void
send_touch(struct sc_keymap *km, uint64_t pointer_id,
           enum android_motionevent_action action, float nx, float ny) {
    if (!km->controller || km->camera || !km->screen || !km->screen->video) {
        return;
    }
    if (km->screen->rect.w < 1.0f || km->screen->rect.h < 1.0f) {
        return;
    }

    nx = clamp01(nx);
    ny = clamp01(ny);

    float density = sc_sdl_get_window_pixel_density(km->screen->window);
    if (density < 1.0f) {
        density = 1.0f;
    }
    float wx = (km->screen->rect.x + nx * km->screen->rect.w) / density;
    float wy = (km->screen->rect.y + ny * km->screen->rect.h) / density;

    struct sc_point pt =
        sc_screen_convert_window_to_frame_coords(km->screen, wx, wy);

    struct sc_control_msg msg = {
        .type = SC_CONTROL_MSG_TYPE_INJECT_TOUCH_EVENT,
        .inject_touch_event = {
            .action = action,
            .action_button = 0,
            .buttons = 0,
            .pointer_id = pointer_id,
            .position = {
                .screen_size = km->screen->frame_size,
                .point = pt,
            },
            .pressure = (action == AMOTION_EVENT_ACTION_UP) ? 0.0f : 1.0f,
        },
    };
    if (!sc_controller_push_msg(km->controller, &msg)) {
        LOGW("Keymap could not inject touch event");
    }
}

static void
set_aim_locked(struct sc_keymap *km, bool locked) {
    if (km->aim_locked == locked) {
        return;
    }
    km->aim_locked = locked;
    if (km->screen && km->screen->window) {
        SDL_SetWindowRelativeMouseMode(km->screen->window, locked);
    }
    if (!locked && km->aim_down) {
        send_touch(km, SC_KM_PTR_AIM, AMOTION_EVENT_ACTION_UP,
                   km->aim_cur_x, km->aim_cur_y);
        km->aim_down = false;
    }
}

static void
update_wasd_joystick(struct sc_keymap *km) {
    struct sc_keymap_preset *p = active_preset(km);
    if (!p) {
        return;
    }

    int vy = (km->wasd_keys[2] ? 1 : 0) - (km->wasd_keys[0] ? 1 : 0);
    int vx = (km->wasd_keys[3] ? 1 : 0) - (km->wasd_keys[1] ? 1 : 0);

    if (vx == 0 && vy == 0) {
        if (km->wasd_down) {
            send_touch(km, SC_KM_PTR_WASD, AMOTION_EVENT_ACTION_UP,
                       km->wasd_cur_x, km->wasd_cur_y);
            km->wasd_down = false;
        }
        return;
    }

    float dx = (float) vx;
    float dy = (float) vy;
    float len = sqrtf(dx * dx + dy * dy);
    if (len > 0.0f) {
        dx /= len;
        dy /= len;
    }

    float aspect = 1.0f;
    if (km->screen && km->screen->rect.h > 1.0f) {
        aspect = km->screen->rect.w / km->screen->rect.h;
    }
    float rx = p->wasd_r * (km->shift_down ? 1.35f : 1.0f);
    float ry = rx * aspect;

    float tx = clamp01(p->wasd_x + dx * rx);
    float ty = clamp01(p->wasd_y + dy * ry);

    if (!km->wasd_down) {
        send_touch(km, SC_KM_PTR_WASD, AMOTION_EVENT_ACTION_DOWN,
                   p->wasd_x, p->wasd_y);
        km->wasd_down = true;
    }
    km->wasd_cur_x = tx;
    km->wasd_cur_y = ty;
    send_touch(km, SC_KM_PTR_WASD, AMOTION_EVENT_ACTION_MOVE, tx, ty);
}

static void
handle_aim_motion(struct sc_keymap *km, float dx_rel, float dy_rel) {
    struct sc_keymap_preset *p = active_preset(km);
    if (!p || !km->screen || km->screen->rect.w < 1.0f || km->screen->rect.h < 1.0f) {
        return;
    }

    float density = sc_sdl_get_window_pixel_density(km->screen->window);
    if (density < 1.0f) {
        density = 1.0f;
    }
    float dnx = (dx_rel * density * p->sensitivity) / km->screen->rect.w;
    float dny = (dy_rel * density * p->sensitivity) / km->screen->rect.h;

    if (!km->aim_down) {
        km->aim_cur_x = p->aim_x;
        km->aim_cur_y = p->aim_y;
        send_touch(km, SC_KM_PTR_AIM, AMOTION_EVENT_ACTION_DOWN,
                   km->aim_cur_x, km->aim_cur_y);
        km->aim_down = true;
    }

    float next_x = km->aim_cur_x + dnx;
    float next_y = km->aim_cur_y + dny;

    // Re-anchor touch finger smoothly near edge for unlimited 360-deg camera turn
    if (next_x < 0.08f || next_x > 0.94f || next_y < 0.08f || next_y > 0.90f) {
        send_touch(km, SC_KM_PTR_AIM, AMOTION_EVENT_ACTION_UP,
                   km->aim_cur_x, km->aim_cur_y);
        km->aim_cur_x = p->aim_x;
        km->aim_cur_y = p->aim_y;
        send_touch(km, SC_KM_PTR_AIM, AMOTION_EVENT_ACTION_DOWN,
                   km->aim_cur_x, km->aim_cur_y);
        next_x = clamp01(p->aim_x + dnx);
        next_y = clamp01(p->aim_y + dny);
    }

    km->aim_cur_x = next_x;
    km->aim_cur_y = next_y;
    send_touch(km, SC_KM_PTR_AIM, AMOTION_EVENT_ACTION_MOVE, next_x, next_y);
}

void
sc_keymap_init(struct sc_keymap *km, struct sc_screen *screen,
               struct sc_controller *controller, bool camera) {
    memset(km, 0, sizeof(*km));
    km->screen = screen;
    km->controller = controller;
    km->camera = camera;
    km->mode = SC_KEYMAP_OFF;
    km->drag_target = KM_DRAG_NONE;

    init_default_fps(&km->presets[0]);
    init_default_tps(&km->presets[1]);
    preset_load(&km->presets[0], SC_KEYMAP_FPS);
    preset_load(&km->presets[1], SC_KEYMAP_TPS);
}

void
sc_keymap_release_all(struct sc_keymap *km) {
    set_aim_locked(km, false);

    struct sc_keymap_preset *p = active_preset(km);
    if (km->wasd_down) {
        send_touch(km, SC_KM_PTR_WASD, AMOTION_EVENT_ACTION_UP,
                   km->wasd_cur_x, km->wasd_cur_y);
        km->wasd_down = false;
    }
    memset(km->wasd_keys, 0, sizeof(km->wasd_keys));
    km->shift_down = false;

    if (km->lmb_down && p) {
        send_touch(km, SC_KM_PTR_LMB, AMOTION_EVENT_ACTION_UP,
                   p->lmb_x, p->lmb_y);
    }
    km->lmb_down = false;

    if (km->rmb_down && p) {
        send_touch(km, SC_KM_PTR_RMB, AMOTION_EVENT_ACTION_UP,
                   p->rmb_x, p->rmb_y);
    }
    km->rmb_down = false;

    for (int pr = 0; pr < 2; ++pr) {
        for (int i = 0; i < SC_KEYMAP_MAX_BINDINGS; ++i) {
            if (km->presets[pr].keys[i].down) {
                send_touch(km, SC_KM_PTR_KEY_BASE + (uint64_t) i,
                           AMOTION_EVENT_ACTION_UP,
                           km->presets[pr].keys[i].x,
                           km->presets[pr].keys[i].y);
                km->presets[pr].keys[i].down = false;
            }
        }
    }
    km->drag_target = KM_DRAG_NONE;
}

void
sc_keymap_set_mode(struct sc_keymap *km, enum sc_keymap_mode mode) {
    if (km->mode == mode) {
        return;
    }
    sc_keymap_release_all(km);
    km->mode = mode;
    if (mode == SC_KEYMAP_OFF) {
        km->edit_mode = false;
    }
}

void
sc_keymap_cycle_mode(struct sc_keymap *km) {
    if (km->camera || !km->controller) {
        return;
    }
    enum sc_keymap_mode next = SC_KEYMAP_OFF;
    if (km->mode == SC_KEYMAP_OFF) {
        next = SC_KEYMAP_FPS;
    } else if (km->mode == SC_KEYMAP_FPS) {
        next = SC_KEYMAP_TPS;
    } else {
        next = SC_KEYMAP_OFF;
    }
    sc_keymap_set_mode(km, next);
}

void
sc_keymap_toggle_edit(struct sc_keymap *km) {
    if (km->camera || !km->controller) {
        return;
    }
    if (km->mode == SC_KEYMAP_OFF) {
        sc_keymap_set_mode(km, SC_KEYMAP_FPS);
    }
    sc_keymap_release_all(km);
    km->edit_mode = !km->edit_mode;
}

const char *
sc_keymap_mode_label(enum sc_keymap_mode mode) {
    switch (mode) {
        case SC_KEYMAP_FPS: return "FPS";
        case SC_KEYMAP_TPS: return "TPS";
        default: return "OFF";
    }
}

static bool
point_near_norm(const SDL_FRect *vr, float px, float py, float nx, float ny,
                float rad_px) {
    float cx = vr->x + nx * vr->w;
    float cy = vr->y + ny * vr->h;
    float dx = px - cx;
    float dy = py - cy;
    return (dx * dx + dy * dy) <= (rad_px * rad_px);
}

static int
pick_edit_target(const struct sc_keymap_preset *p, const SDL_FRect *vr,
                 float px, float py, float density) {
    float key_r = 18.0f * density;
    for (int i = SC_KEYMAP_MAX_BINDINGS - 1; i >= 0; --i) {
        if (point_near_norm(vr, px, py, p->keys[i].x, p->keys[i].y, key_r)) {
            return i;
        }
    }
    if (point_near_norm(vr, px, py, p->lmb_x, p->lmb_y, 20.0f * density)) {
        return KM_DRAG_LMB;
    }
    if (point_near_norm(vr, px, py, p->rmb_x, p->rmb_y, 20.0f * density)) {
        return KM_DRAG_RMB;
    }
    if (point_near_norm(vr, px, py, p->aim_x, p->aim_y, 22.0f * density)) {
        return KM_DRAG_AIM;
    }
    float wasd_rad = p->wasd_r * vr->w;
    if (wasd_rad < 28.0f * density) {
        wasd_rad = 28.0f * density;
    }
    if (point_near_norm(vr, px, py, p->wasd_x, p->wasd_y, wasd_rad)) {
        return KM_DRAG_WASD;
    }
    return KM_DRAG_NONE;
}

static void
apply_drag_position(struct sc_keymap_preset *p, int target, float nx, float ny) {
    nx = clamp01(nx);
    ny = clamp01(ny);
    if (target == KM_DRAG_WASD) {
        p->wasd_x = nx;
        p->wasd_y = ny;
    } else if (target == KM_DRAG_AIM) {
        p->aim_x = nx;
        p->aim_y = ny;
    } else if (target == KM_DRAG_LMB) {
        p->lmb_x = nx;
        p->lmb_y = ny;
    } else if (target == KM_DRAG_RMB) {
        p->rmb_x = nx;
        p->rmb_y = ny;
    } else if (target >= 0 && target < SC_KEYMAP_MAX_BINDINGS) {
        p->keys[target].x = nx;
        p->keys[target].y = ny;
    }
}

static bool
handle_key_event(struct sc_keymap *km, const SDL_KeyboardEvent *kev,
                 bool *needs_redraw) {
    bool down = (kev->type == SDL_EVENT_KEY_DOWN);
    SDL_Scancode sc = kev->scancode;

    if (down && !kev->repeat) {
        if (sc == SDL_SCANCODE_F1) {
            sc_keymap_cycle_mode(km);
            *needs_redraw = true;
            return true;
        }
        if (sc == SDL_SCANCODE_F2) {
            sc_keymap_toggle_edit(km);
            *needs_redraw = true;
            return true;
        }
        if (sc == SDL_SCANCODE_F3) {
            enum sc_keymap_mode next = (km->mode == SC_KEYMAP_FPS)
                                     ? SC_KEYMAP_TPS
                                     : SC_KEYMAP_FPS;
            sc_keymap_set_mode(km, next);
            *needs_redraw = true;
            return true;
        }
    }

    struct sc_keymap_preset *p = active_preset(km);
    if (!p) {
        return false;
    }

    if (km->edit_mode) {
        if (down && !kev->repeat && sc == SDL_SCANCODE_BACKSPACE) {
            if (km->mode == SC_KEYMAP_FPS) {
                init_default_fps(p);
            } else {
                init_default_tps(p);
            }
            preset_save(p, km->mode);
            *needs_redraw = true;
            return true;
        }
        return false;
    }

    if (down && !kev->repeat) {
        if (sc == SDL_SCANCODE_GRAVE || sc == SDL_SCANCODE_LALT
                || sc == SDL_SCANCODE_RALT) {
            set_aim_locked(km, !km->aim_locked);
            *needs_redraw = true;
            return true;
        }
        if (sc == SDL_SCANCODE_ESCAPE && km->aim_locked) {
            set_aim_locked(km, false);
            *needs_redraw = true;
            return true;
        }
        if (sc == SDL_SCANCODE_LEFTBRACKET) {
            p->sensitivity = fmaxf(0.2f, p->sensitivity - 0.1f);
            preset_save(p, km->mode);
            *needs_redraw = true;
            return true;
        }
        if (sc == SDL_SCANCODE_RIGHTBRACKET) {
            p->sensitivity = fminf(4.0f, p->sensitivity + 0.1f);
            preset_save(p, km->mode);
            *needs_redraw = true;
            return true;
        }
    }

    if (kev->repeat) {
        return true;
    }

    // WASD + Left Shift sprint
    int wasd_idx = -1;
    if (sc == SDL_SCANCODE_W) {
        wasd_idx = 0;
    } else if (sc == SDL_SCANCODE_A) {
        wasd_idx = 1;
    } else if (sc == SDL_SCANCODE_S) {
        wasd_idx = 2;
    } else if (sc == SDL_SCANCODE_D) {
        wasd_idx = 3;
    }
    if (wasd_idx >= 0) {
        km->wasd_keys[wasd_idx] = down;
        update_wasd_joystick(km);
        return true;
    }
    if (sc == SDL_SCANCODE_LSHIFT) {
        km->shift_down = down;
        if (km->wasd_down) {
            update_wasd_joystick(km);
        }
        return true;
    }

    // Customizable single-tap/hold action bindings
    for (int i = 0; i < SC_KEYMAP_MAX_BINDINGS; ++i) {
        if (p->keys[i].scancode == sc) {
            if (p->keys[i].down != down) {
                p->keys[i].down = down;
                send_touch(km, SC_KM_PTR_KEY_BASE + (uint64_t) i,
                           down ? AMOTION_EVENT_ACTION_DOWN
                                : AMOTION_EVENT_ACTION_UP,
                           p->keys[i].x, p->keys[i].y);
            }
            return true;
        }
    }

    return false;
}

bool
sc_keymap_handle_event(struct sc_keymap *km, const SDL_Event *event,
                       bool *needs_redraw) {
    *needs_redraw = false;
    if (km->camera || !km->controller) {
        return false;
    }

    switch (event->type) {
        case SDL_EVENT_WINDOW_FOCUS_LOST:
            if (km->mode != SC_KEYMAP_OFF) {
                sc_keymap_release_all(km);
                *needs_redraw = true;
            }
            return false;

        case SDL_EVENT_KEY_DOWN:
        case SDL_EVENT_KEY_UP:
            return handle_key_event(km, &event->key, needs_redraw);

        default:
            break;
    }

    struct sc_keymap_preset *p = active_preset(km);
    if (!p || !km->screen || km->screen->rect.w < 1.0f || km->screen->rect.h < 1.0f) {
        return false;
    }

    float density = sc_sdl_get_window_pixel_density(km->screen->window);
    if (density < 1.0f) {
        density = 1.0f;
    }
    const SDL_FRect *vr = &km->screen->rect;

    if (km->edit_mode) {
        if (event->type == SDL_EVENT_MOUSE_BUTTON_DOWN
                && event->button.button == SDL_BUTTON_LEFT) {
            float px = event->button.x * density;
            float py = event->button.y * density;
            km->drag_target = pick_edit_target(p, vr, px, py, density);
            *needs_redraw = (km->drag_target != KM_DRAG_NONE);
            return true;
        }
        if (event->type == SDL_EVENT_MOUSE_MOTION && km->drag_target != KM_DRAG_NONE) {
            float px = event->motion.x * density;
            float py = event->motion.y * density;
            float nx = (px - vr->x) / vr->w;
            float ny = (py - vr->y) / vr->h;
            apply_drag_position(p, km->drag_target, nx, ny);
            *needs_redraw = true;
            return true;
        }
        if (event->type == SDL_EVENT_MOUSE_BUTTON_UP
                && event->button.button == SDL_BUTTON_LEFT) {
            if (km->drag_target != KM_DRAG_NONE) {
                km->drag_target = KM_DRAG_NONE;
                preset_save(p, km->mode);
                *needs_redraw = true;
            }
            return true;
        }
        return false;
    }

    if (!km->aim_locked) {
        return false;
    }

    if (event->type == SDL_EVENT_MOUSE_MOTION) {
        handle_aim_motion(km, event->motion.xrel, event->motion.yrel);
        return true;
    }
    if (event->type == SDL_EVENT_MOUSE_BUTTON_DOWN
            || event->type == SDL_EVENT_MOUSE_BUTTON_UP) {
        bool down = (event->type == SDL_EVENT_MOUSE_BUTTON_DOWN);
        if (event->button.button == SDL_BUTTON_LEFT) {
            if (km->lmb_down != down) {
                km->lmb_down = down;
                send_touch(km, SC_KM_PTR_LMB,
                           down ? AMOTION_EVENT_ACTION_DOWN
                                : AMOTION_EVENT_ACTION_UP,
                           p->lmb_x, p->lmb_y);
            }
            return true;
        }
        if (event->button.button == SDL_BUTTON_RIGHT) {
            if (km->rmb_down != down) {
                km->rmb_down = down;
                send_touch(km, SC_KM_PTR_RMB,
                           down ? AMOTION_EVENT_ACTION_DOWN
                                : AMOTION_EVENT_ACTION_UP,
                           p->rmb_x, p->rmb_y);
            }
            return true;
        }
    }

    return false;
}

static void
draw_ring(SDL_Renderer *r, float cx, float cy, float radius) {
    int ri = (int) roundf(radius);
    if (ri < 4) {
        return;
    }
    for (int deg = 0; deg < 360; deg += 3) {
        float rad = (float) deg * 0.0174532925f;
        float x = cx + cosf(rad) * radius;
        float y = cy + sinf(rad) * radius;
        SDL_RenderPoint(r, x, y);
        SDL_RenderPoint(r, x + 1.0f, y);
    }
}

static void
draw_node_pill(SDL_Renderer *r, float cx, float cy, float density,
               const char *text, bool highlight, bool edit_mode) {
    int ps = (int) fmaxf(1.0f, roundf(density * 1.4f));
    float tw = (float) sc_ui_text_width(ps, text);
    float th = (float) sc_ui_text_height(ps);
    float pw = fmaxf(26.0f * density, tw + 10.0f * density);
    float ph = th + 8.0f * density;

    SDL_FRect pill = {
        (float) (int32_t) (cx - pw * 0.5f + 0.5f),
        (float) (int32_t) (cy - ph * 0.5f + 0.5f),
        (float) (int32_t) (pw + 0.5f),
        (float) (int32_t) (ph + 0.5f),
    };

    uint8_t bg_a = edit_mode ? 205 : 135;
    if (highlight) {
        SDL_SetRenderDrawColor(r, 37, 99, 235, 225);
    } else {
        SDL_SetRenderDrawColor(r, 18, 22, 30, bg_a);
    }
    SDL_RenderFillRect(r, &pill);

    if (highlight || edit_mode) {
        SDL_SetRenderDrawColor(r, 96, 165, 250, 230);
    } else {
        SDL_SetRenderDrawColor(r, 148, 163, 184, 185);
    }
    SDL_RenderRect(r, &pill);

    SDL_SetRenderDrawColor(r, 248, 250, 252, edit_mode ? 255 : 220);
    sc_ui_draw_text(r, pill.x + (pill.w - tw) * 0.5f,
                    pill.y + (pill.h - th) * 0.5f, ps, text);
}

void
sc_keymap_render(const struct sc_keymap *km, SDL_Renderer *renderer,
                 const SDL_FRect *video_rect, float density) {
    const struct sc_keymap_preset *p = active_preset_const(km);
    if (!p || !video_rect || video_rect->w < 32.0f || video_rect->h < 32.0f) {
        return;
    }
    if (density < 1.0f) {
        density = 1.0f;
    }

    SDL_SetRenderDrawBlendMode(renderer, SDL_BLENDMODE_BLEND);

    // Subtle HUD tint during edit mode so controls pop clearly
    if (km->edit_mode) {
        SDL_SetRenderDrawColor(renderer, 10, 14, 24, 95);
        SDL_RenderFillRect(renderer, video_rect);
    }

    // Virtual WASD ring + center pill
    float wx = video_rect->x + p->wasd_x * video_rect->w;
    float wy = video_rect->y + p->wasd_y * video_rect->h;
    float wr = p->wasd_r * video_rect->w;
    if (wr < 24.0f * density) {
        wr = 24.0f * density;
    }
    SDL_SetRenderDrawColor(renderer, 96, 165, 250, km->edit_mode ? 210 : 120);
    draw_ring(renderer, wx, wy, wr);
    draw_node_pill(renderer, wx, wy, density, "WASD",
                   km->drag_target == KM_DRAG_WASD || km->wasd_down,
                   km->edit_mode);

    // AIM anchor
    float ax = video_rect->x + p->aim_x * video_rect->w;
    float ay = video_rect->y + p->aim_y * video_rect->h;
    SDL_SetRenderDrawColor(renderer, 52, 211, 153, km->edit_mode ? 215 : 130);
    draw_ring(renderer, ax, ay, 18.0f * density);
    draw_node_pill(renderer, ax, ay, density, "AIM",
                   km->drag_target == KM_DRAG_AIM || km->aim_locked,
                   km->edit_mode);

    // LMB / RMB nodes
    draw_node_pill(renderer, video_rect->x + p->lmb_x * video_rect->w,
                   video_rect->y + p->lmb_y * video_rect->h, density, "LMB",
                   km->drag_target == KM_DRAG_LMB || km->lmb_down,
                   km->edit_mode);
    draw_node_pill(renderer, video_rect->x + p->rmb_x * video_rect->w,
                   video_rect->y + p->rmb_y * video_rect->h, density, "RMB",
                   km->drag_target == KM_DRAG_RMB || km->rmb_down,
                   km->edit_mode);

    // Action key bindings
    for (int i = 0; i < SC_KEYMAP_MAX_BINDINGS; ++i) {
        draw_node_pill(renderer, video_rect->x + p->keys[i].x * video_rect->w,
                       video_rect->y + p->keys[i].y * video_rect->h,
                       density, p->keys[i].label,
                       km->drag_target == i || p->keys[i].down,
                       km->edit_mode);
    }

    // Compact top-center HUD status banner
    char hud[96];
    if (km->edit_mode) {
        snprintf(hud, sizeof(hud),
                 "[%s EDIT] Drag icons | F2:Done | Backspace:Reset",
                 sc_keymap_mode_label(km->mode));
    } else if (km->aim_locked) {
        snprintf(hud, sizeof(hud),
                 "[%s] AIM LOCKED (~ or Alt to unlock) | Sens:%.1fx ([/])",
                 sc_keymap_mode_label(km->mode), p->sensitivity);
    } else {
        snprintf(hud, sizeof(hud),
                 "[%s] ~:Aim Lock | F1:Mode | F2:Edit | F3:FPS/TPS",
                 sc_keymap_mode_label(km->mode));
    }

    int ps = (int) fmaxf(1.0f, roundf(density * 1.25f));
    float tw = (float) sc_ui_text_width(ps, hud);
    float th = (float) sc_ui_text_height(ps);
    SDL_FRect banner = {
        video_rect->x + (video_rect->w - (tw + 16.0f * density)) * 0.5f,
        video_rect->y + 8.0f * density,
        tw + 16.0f * density,
        th + 8.0f * density,
    };
    SDL_SetRenderDrawColor(renderer, 15, 18, 26, 200);
    SDL_RenderFillRect(renderer, &banner);
    SDL_SetRenderDrawColor(renderer, 59, 130, 246, 210);
    SDL_RenderRect(renderer, &banner);
    SDL_SetRenderDrawColor(renderer, 243, 244, 246, 255);
    sc_ui_draw_text(renderer, banner.x + 8.0f * density,
                    banner.y + 4.0f * density, ps, hud);

    SDL_SetRenderDrawBlendMode(renderer, SDL_BLENDMODE_NONE);
}
