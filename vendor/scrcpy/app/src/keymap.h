#ifndef SC_KEYMAP_H
#define SC_KEYMAP_H

#include "common.h"

#include <stdbool.h>
#include <stdint.h>
#include <SDL3/SDL.h>

#include "controller.h"

#define SC_KEYMAP_MAX_BINDINGS 12

enum sc_keymap_mode {
    SC_KEYMAP_OFF = 0,
    SC_KEYMAP_FPS,
    SC_KEYMAP_TPS,
};

struct sc_keymap_binding {
    SDL_Scancode scancode;
    char label[8];
    float x; // normalized [0..1] on displayed video area
    float y;
    bool down;
};

struct sc_keymap_preset {
    float wasd_x;
    float wasd_y;
    float wasd_r;
    float aim_x;
    float aim_y;
    float lmb_x;
    float lmb_y;
    float rmb_x;
    float rmb_y;
    float sensitivity;
    struct sc_keymap_binding keys[SC_KEYMAP_MAX_BINDINGS];
};

struct sc_screen;

struct sc_keymap {
    struct sc_screen *screen;
    struct sc_controller *controller;
    bool camera;

    enum sc_keymap_mode mode;
    bool edit_mode;
    bool aim_locked;

    struct sc_keymap_preset presets[2]; // [0] = FPS, [1] = TPS

    // Runtime multi-touch state
    bool wasd_keys[4]; // W, A, S, D
    bool shift_down;
    bool wasd_down;
    float wasd_cur_x;
    float wasd_cur_y;

    bool aim_down;
    float aim_cur_x;
    float aim_cur_y;

    bool lmb_down;
    bool rmb_down;

    // Live drag state while edit_mode is active (-1 = none)
    // Special targets: -2 = WASD, -3 = AIM, -4 = LMB, -5 = RMB, >=0 = binding idx
    int drag_target;
};

void
sc_keymap_init(struct sc_keymap *km, struct sc_screen *screen,
               struct sc_controller *controller, bool camera);

void
sc_keymap_release_all(struct sc_keymap *km);

void
sc_keymap_set_mode(struct sc_keymap *km, enum sc_keymap_mode mode);

void
sc_keymap_cycle_mode(struct sc_keymap *km);

void
sc_keymap_toggle_edit(struct sc_keymap *km);

const char *
sc_keymap_mode_label(enum sc_keymap_mode mode);

bool
sc_keymap_handle_event(struct sc_keymap *km, const SDL_Event *event,
                       bool *needs_redraw);

void
sc_keymap_render(const struct sc_keymap *km, SDL_Renderer *renderer,
                 const SDL_FRect *video_rect, float density);

#endif
