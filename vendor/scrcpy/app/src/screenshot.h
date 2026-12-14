#ifndef SC_SCREENSHOT_H
#define SC_SCREENSHOT_H

#include "common.h"

#include <stdbool.h>
#include <stddef.h>
#include <SDL3/SDL.h>

bool
sc_screenshot_capture(SDL_Renderer *renderer, const SDL_FRect *video_rect,
                      char *saved_name, size_t saved_name_size);

void
sc_screenshot_get_output_dir(char *buf, size_t buf_size);

#endif
