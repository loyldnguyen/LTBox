#ifndef SC_UI_FONT_H
#define SC_UI_FONT_H

#include "common.h"

#include <SDL3/SDL.h>

int
sc_ui_text_width(int pixel_scale, const char *text);

int
sc_ui_text_height(int pixel_scale);

void
sc_ui_draw_text(SDL_Renderer *r, float x, float y, int pixel_scale,
                const char *text);

void
sc_ui_draw_text_centered(SDL_Renderer *r, SDL_FRect box, int max_scale,
                         const char *text);

#endif
