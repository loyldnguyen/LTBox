#ifndef SC_TOOLBAR_H
#define SC_TOOLBAR_H

#include "common.h"

#include <stdbool.h>
#include <stdint.h>
#include <SDL3/SDL.h>

#include "controller.h"
#include "file_pusher.h"

#define SC_TOOLBAR_LOGICAL_HEIGHT 48
#define SC_TOOLBAR_BUTTON_COUNT 8

struct sc_toolbar {
    SDL_Window *window;
    struct sc_controller *controller;
    struct sc_file_pusher *fp;
    bool enabled;
    bool camera;

    SDL_FRect bar_rect;
    SDL_FRect btn_rects[SC_TOOLBAR_BUTTON_COUNT];
    float scale;

    int hovered_idx;
    int pressed_idx;
    bool key_down_sent;
};

void
sc_toolbar_init(struct sc_toolbar *tb, SDL_Window *window,
                struct sc_controller *controller, struct sc_file_pusher *fp,
                bool enabled, bool camera);

uint16_t
sc_toolbar_get_pixel_height(const struct sc_toolbar *tb);

void
sc_toolbar_layout(struct sc_toolbar *tb, uint16_t win_w, uint16_t win_h);

void
sc_toolbar_render(const struct sc_toolbar *tb, SDL_Renderer *renderer);

bool
sc_toolbar_handle_event(struct sc_toolbar *tb, const SDL_Event *event,
                        bool *needs_redraw);

void
sc_toolbar_handle_picked_file(struct sc_toolbar *tb, const SDL_Event *event);

#endif
