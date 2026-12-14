#ifndef SC_TOOLBAR_H
#define SC_TOOLBAR_H

#include "common.h"

#include <stdbool.h>
#include <stdint.h>
#include <SDL3/SDL.h>

#include "controller.h"
#include "file_pusher.h"
#include "util/tick.h"

#define SC_TOOLBAR_BOTTOM_HEIGHT 48
#define SC_TOOLBAR_SIDE_WIDTH 52
#define SC_TOOLBAR_BUTTON_COUNT 13

struct sc_live_recorder;

struct sc_toolbar {
    SDL_Window *window;
    struct sc_controller *controller;
    struct sc_file_pusher *fp;
    struct sc_live_recorder *live_recorder;

    bool enabled;
    bool camera;
    bool display_power_off;
    bool always_on_top;

    bool screenshot_requested;

    SDL_FRect bottom_rect;
    SDL_FRect left_rect;
    SDL_FRect right_rect;
    SDL_FRect btn_rects[SC_TOOLBAR_BUTTON_COUNT];
    float left_divider_y;
    float right_divider_y;
    float scale;

    int hovered_idx;
    int pressed_idx;
    bool key_down_sent;

    char toast_text[96];
    sc_tick toast_until;

    SDL_Texture *tex_bottom;
    SDL_Texture *tex_left;
    SDL_Texture *tex_right;
    int tex_bottom_w;
    int tex_bottom_h;
    int tex_left_w;
    int tex_left_h;
    int tex_right_w;
    int tex_right_h;
    bool dirty;
    bool last_recording;
    uint32_t last_rec_sec;
    bool last_toast_active;
};

void
sc_toolbar_init(struct sc_toolbar *tb, SDL_Window *window,
                struct sc_controller *controller, struct sc_file_pusher *fp,
                struct sc_live_recorder *live_recorder, bool enabled,
                bool camera, bool initial_always_on_top);

void
sc_toolbar_destroy(struct sc_toolbar *tb);

uint16_t
sc_toolbar_get_bottom_pixel_height(const struct sc_toolbar *tb);

uint16_t
sc_toolbar_get_side_pixel_width(const struct sc_toolbar *tb);

void
sc_toolbar_layout(struct sc_toolbar *tb, uint16_t win_w, uint16_t win_h);

void
sc_toolbar_show_toast(struct sc_toolbar *tb, const char *text);

void
sc_toolbar_render(struct sc_toolbar *tb, SDL_Renderer *renderer);

bool
sc_toolbar_handle_event(struct sc_toolbar *tb, const SDL_Event *event,
                        bool *needs_redraw);

void
sc_toolbar_handle_picked_file(struct sc_toolbar *tb, const SDL_Event *event);

#endif
